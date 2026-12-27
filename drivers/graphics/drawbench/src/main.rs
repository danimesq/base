use std::fs::OpenOptions;
use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant};

use drm::buffer::DrmFourcc;
use drm::control::connector::State;
use drm::control::{ClipRect, Device};
use graphics_ipc::{CpuBackedBuffer, DrmHandle};
use inputd::ConsumerHandle;

/// Open the display through inputd so the test exercises the same VT routing
/// used by Orbital and the normal desktop stack.
fn open_display_with_retry() -> io::Result<(ConsumerHandle, DrmHandle)> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last_error = None;

    loop {
        match ConsumerHandle::new_vt() {
            Ok(input) => match input.open_display() {
                Ok(file) => match DrmHandle::from_file(file) {
                    Ok(display) => return Ok((input, display)),
                    Err(error) => last_error = Some(error),
                },
                Err(error) => last_error = Some(error),
            },
            Err(error) => last_error = Some(error),
        }

        if Instant::now() >= deadline {
            return Err(last_error.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::TimedOut, "display scheme did not appear")
            }));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// Emit a serial-visible marker through Redox's debug scheme. Keep stdout as a
/// fallback so this remains useful when run from an ordinary terminal.
fn marker(message: &str) {
    let line = format!("{message}\n");
    if let Ok(mut debug) = OpenOptions::new()
        .write(true)
        .open("/scheme/debug/no-preserve")
    {
        if debug.write_all(line.as_bytes()).is_ok() {
            return;
        }
    }
    print!("{line}");
}

/// Paint an invariant eight-bar image. The host-side QMP test samples the
/// center of each bar and the black border after a scanout flush.
fn paint_test_pattern(buffer: &mut CpuBackedBuffer, width: u32, height: u32) {
    const COLORS: [u32; 8] = [
        0xFFFF_0000, // red
        0xFF00_FF00, // green
        0xFF00_00FF, // blue
        0xFFFF_FFFF, // white
        0xFFFF_FF00, // yellow
        0xFF00_FFFF, // cyan
        0xFFFF_00FF, // magenta
        0xFF40_4040, // neutral gray
    ];
    const BORDER: u32 = 0xFF00_0000;
    const BORDER_SIZE: u32 = 8;

    let pitch_bytes = buffer.buffer().pitch() as usize;
    let pitch_pixels = pitch_bytes / 4;
    let raw_pixels = buffer.shadow_buf();
    assert!(pitch_bytes >= width as usize * 4);
    assert!(raw_pixels.len() >= pitch_bytes * height as usize);

    // Write bytes rather than casting Vec<u8> storage to u32. The allocator's
    // byte alignment is not a Rust guarantee for u32 access on AArch32.
    for y in 0..height {
        for x in 0..width {
            let value = if x < BORDER_SIZE
                || y < BORDER_SIZE
                || x >= width.saturating_sub(BORDER_SIZE)
                || y >= height.saturating_sub(BORDER_SIZE)
            {
                BORDER
            } else {
                let bar = ((u64::from(x) * COLORS.len() as u64) / u64::from(width)) as usize;
                COLORS[bar.min(COLORS.len() - 1)]
            };
            let offset = (y as usize * pitch_pixels + x as usize) * 4;
            raw_pixels[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
}

fn run_display_smoke() -> Result<(), Box<dyn std::error::Error>> {
    marker("ARMV7: VIRTIO_GPU_SMOKE WAITING_FOR_DISPLAY");
    let (_input_handle, display_handle) = open_display_with_retry()?;

    let connector_info = loop {
        let resources = display_handle.resource_handles()?;
        let found = resources.connectors().iter().find_map(|&connector| {
            match display_handle.get_connector(connector, true) {
                Ok(info) if info.state() == State::Connected && !info.modes().is_empty() => {
                    Some(info)
                }
                _ => None,
            }
        });
        if let Some(info) = found {
            break info;
        }
        thread::sleep(Duration::from_millis(100));
    };

    let mode = connector_info
        .modes()
        .iter()
        .copied()
        .find(|mode| mode.size() == (720, 576))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "VirtIO-GPU did not advertise the default 720x576 (576p) mode",
            )
        })?;
    let (width, height) = mode.size();

    let encoder = *connector_info
        .encoders()
        .first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "connected connector has no encoder"))?;
    let resources = display_handle.resource_handles()?;
    let possible_crtcs = display_handle.get_encoder(encoder)?.possible_crtcs();
    let crtc = *resources
        .filter_crtcs(possible_crtcs)
        .first()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "connected encoder has no compatible CRTC"))?;

    let mut buffer = CpuBackedBuffer::new(
        &display_handle,
        (width.into(), height.into()),
        DrmFourcc::Argb8888,
        32,
    )?;
    paint_test_pattern(&mut buffer, u32::from(width), u32::from(height));

    let fb = display_handle.add_framebuffer(buffer.buffer(), 32, 32)?;
    display_handle.set_crtc(
        crtc,
        Some(fb),
        (0, 0),
        &[connector_info.handle()],
        Some(mode),
    )?;

    let full_frame = ClipRect::new(0, 0, width, height);
    buffer.sync_rect(0, 0, u32::from(width), u32::from(height));
    display_handle.dirty_framebuffer(fb, &[full_frame])?;

    marker(&format!(
        "ARMV7: VIRTIO_GPU_SMOKE FRAME_SUBMITTED {}x{} pitch={} format=ARGB8888 bars=8 border=8",
        width,
        height,
        buffer.buffer().pitch()
    ));

    // Keep the initfs oneshot pending while CI captures the first scanout.
    // When this returns, Init is allowed to continue to rootfs and start
    // Orbital, so the same guest can validate both layers sequentially.
    thread::sleep(Duration::from_secs(15));
    Ok(())
}

fn run_benchmark() {
    let input_handle = ConsumerHandle::new_vt().unwrap();
    let display_handle = DrmHandle::from_file(input_handle.open_display().unwrap()).unwrap();

    let connector_info = display_handle
        .resource_handles()
        .unwrap()
        .connectors()
        .iter()
        .find_map(|&connector| {
            let info = display_handle.get_connector(connector, true).unwrap();
            if info.state() == State::Connected {
                Some(info)
            } else {
                None
            }
        })
        .expect("no connected display");

    let mode = connector_info.modes()[0];
    let (width, height) = mode.size();
    let encoder = connector_info.encoders()[0];

    let possible_crtcs = display_handle
        .get_encoder(encoder)
        .unwrap()
        .possible_crtcs();
    let crtc = display_handle
        .resource_handles()
        .unwrap()
        .filter_crtcs(possible_crtcs)[0];

    let mut buffer = CpuBackedBuffer::new(
        &display_handle,
        (width.into(), height.into()),
        DrmFourcc::Argb8888,
        32,
    )
    .unwrap();
    let fb = display_handle
        .add_framebuffer(buffer.buffer(), 32, 32)
        .unwrap();

    display_handle
        .set_crtc(
            crtc,
            Some(fb),
            (0, 0),
            &[connector_info.handle()],
            Some(mode),
        )
        .unwrap();

    loop {
        let start = Instant::now();
        for _ in 0..100 {
            let damage = ClipRect::new(0, 0, 512, 512);
            buffer.sync_rect(
                u32::from(damage.x1()),
                u32::from(damage.y1()),
                u32::from(damage.x2() - damage.x1()),
                u32::from(damage.y2() - damage.y1()),
            );
            display_handle.dirty_framebuffer(fb, &[damage]).unwrap()
        }
        println!("100 frames took {:?}", start.elapsed());
        thread::sleep(Duration::from_millis(500));
    }
}

fn main() {
    let smoke = std::env::args().any(|arg| arg == "--smoke");
    if smoke {
        if let Err(error) = run_display_smoke() {
            marker(&format!("ARMV7: VIRTIO_GPU_SMOKE FAILED: {error}"));
            panic!("deterministic display smoke failed: {error}");
        }
    } else {
        run_benchmark();
    }
}
