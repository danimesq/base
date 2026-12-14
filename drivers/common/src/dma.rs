use std::mem::{self, MaybeUninit};
use std::ops::{Deref, DerefMut};
use std::ptr;
#[cfg(not(any(target_arch = "arm", target_arch = "aarch64")))]
use std::sync::atomic::fence;
use std::sync::atomic::{compiler_fence, Ordering};
use std::sync::LazyLock;

use libredox::call::MmapArgs;
use libredox::error::Result;
use libredox::{flag, Fd};
use syscall::PAGE_SIZE;

use crate::{memory_root_fd, MemoryType, VirtaddrTranslationHandle};

/// Defines the platform-specific memory type for DMA operations
///
/// - On x86 systems, DMA uses Write-back memory ([`MemoryType::Writeback`])
/// - On AArch64 and ARMv7 systems, DMA uses uncacheable memory ([`MemoryType::Uncacheable`])
const DMA_MEMTY: MemoryType = {
    if cfg!(any(target_arch = "x86", target_arch = "x86_64")) {
        // x86 ensures cache coherence with DMA memory
        MemoryType::Writeback
    } else if cfg!(target_arch = "aarch64") {
        // aarch64 currently must map DMA memory without caching to ensure coherence
        MemoryType::Uncacheable
    } else if cfg!(target_arch = "arm") {
        // ARMv7 LPAE maps Uncacheable to Normal non-cacheable memory (MAIR AttrIdx 2).
        // This is distinct from Device memory (AttrIdx 1) and avoids userspace cache
        // maintenance, which is not available to ordinary Redox driver processes.
        MemoryType::Uncacheable
    } else if cfg!(target_arch = "riscv64") {
        // FIXME check this out more
        MemoryType::Uncacheable
    } else {
        panic!("invalid arch")
    }
};

/// Orders CPU accesses to a DMA buffer before ownership is handed to a device.
///
/// ARMv7 buffers use Normal non-cacheable user mappings. The kernel first
/// cleans and invalidates its cacheable direct-map alias when the allocation is
/// created; while the grant is alive, drivers must access it only through this
/// non-cacheable mapping. The system barrier still orders writes before MMIO.
#[inline]
fn dma_write_barrier() {
    compiler_fence(Ordering::Release);
    #[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
    unsafe {
        core::arch::asm!("dmb sy", options(nostack, preserves_flags));
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "aarch64")))]
    fence(Ordering::Release);
}

/// Orders reads from a DMA buffer after the driver has observed device completion.
///
/// The caller must first observe the controller's completion status. This barrier
/// orders the subsequent CPU reads; it does not wait for the device to complete.
#[inline]
fn dma_read_barrier() {
    #[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
    unsafe {
        core::arch::asm!("dmb sy", options(nostack, preserves_flags));
    }
    #[cfg(not(any(target_arch = "arm", target_arch = "aarch64")))]
    fence(Ordering::Acquire);
    compiler_fence(Ordering::Acquire);
}

/// Returns a file descriptor for zeroized physically-contiguous DMA memory.
///
/// # Returns
///
/// A [Result] containing:
/// - '[Ok]' - A [Fd] (file descriptor) to zeroized, physically continuous DMA usable memory
/// - '[Err]' - The error returned by the provider of the /scheme/memory/zeroed scheme.
///
/// # Errors
///
/// This function can return an error in the following case:
///
/// - The request for the physical memory fails.
pub(crate) fn phys_contiguous_fd() -> Result<Fd> {
    memory_root_fd().openat(
        &format!("zeroed@{DMA_MEMTY}?phys_contiguous"),
        flag::O_CLOEXEC,
        0,
    )
}

fn page_aligned_len(length: usize) -> Result<usize> {
    if length == 0 {
        return Err(libredox::error::Error::new(libredox::errno::EINVAL));
    }

    length
        .checked_add(PAGE_SIZE - 1)
        .map(|rounded| (rounded / PAGE_SIZE) * PAGE_SIZE)
        .ok_or_else(|| libredox::error::Error::new(libredox::errno::EINVAL))
}

fn validate_dma_alignment(alignment: usize) -> Result<()> {
    if alignment > PAGE_SIZE {
        return Err(libredox::error::Error::new(libredox::errno::EINVAL));
    }
    Ok(())
}

/// Allocates a chunk of physical memory for DMA, and then maps it to virtual memory.
///
/// # Arguments
/// 'length: [usize]' - The length of the memory region. Must be a multiple of [`PAGE_SIZE`]
///
/// # Returns
///
/// A [Result] containing the physical base address and the virtual mapping.
///
/// # Errors
///
/// Returns EINVAL for an empty or non-page-aligned request. Allocation,
/// mapping and virtual-to-physical translation errors are propagated. If page
/// translation reveals non-contiguous physical memory, the mapping is released
/// and EINVAL is returned.
fn alloc_and_map(length: usize, handle: &VirtaddrTranslationHandle) -> Result<(usize, *mut ())> {
    if length == 0 || !length.is_multiple_of(PAGE_SIZE) {
        return Err(libredox::error::Error::new(libredox::errno::EINVAL));
    }
    unsafe {
        let fd = phys_contiguous_fd()?;
        let virt = libredox::call::mmap(MmapArgs {
            fd: fd.raw(),
            offset: 0,                   // ignored
            addr: core::ptr::null_mut(), // ignored
            length,
            flags: flag::MAP_PRIVATE,
            prot: flag::PROT_READ | flag::PROT_WRITE,
        })?;
        let phys = match handle.translate(virt as usize) {
            Ok(phys) if phys.is_multiple_of(PAGE_SIZE) => phys,
            Ok(_) => {
                let _ = libredox::call::munmap(virt as *mut (), length);
                return Err(libredox::error::Error::new(libredox::errno::EINVAL));
            }
            Err(error) => {
                let _ = libredox::call::munmap(virt as *mut (), length);
                return Err(error);
            }
        };

        // Do not rely on debug assertions for a DMA safety property. A device
        // must never be given a buffer whose virtual pages are not physically
        // adjacent. The memory scheme also promises a contiguous allocation,
        // but verify the translated address range before publishing it.
        for page in 1..length.div_ceil(PAGE_SIZE) {
            let Some(offset) = page.checked_mul(PAGE_SIZE) else {
                let _ = libredox::call::munmap(virt as *mut (), length);
                return Err(libredox::error::Error::new(libredox::errno::EINVAL));
            };
            let Some(expected_phys) = phys.checked_add(offset) else {
                let _ = libredox::call::munmap(virt as *mut (), length);
                return Err(libredox::error::Error::new(libredox::errno::EINVAL));
            };
            let Some(virt_page) = (virt as usize).checked_add(offset) else {
                let _ = libredox::call::munmap(virt as *mut (), length);
                return Err(libredox::error::Error::new(libredox::errno::EINVAL));
            };
            let actual_phys = match handle.translate(virt_page) {
                Ok(address) => address,
                Err(error) => {
                    let _ = libredox::call::munmap(virt as *mut (), length);
                    return Err(error);
                }
            };
            if actual_phys != expected_phys {
                let _ = libredox::call::munmap(virt as *mut (), length);
                return Err(libredox::error::Error::new(libredox::errno::EINVAL));
            }
        }
        Ok((phys, virt))
    }
}

/// A safe accessor for DMA memory.
pub struct Dma<T: ?Sized> {
    /// The physical address of the memory
    phys: usize,
    /// The page-aligned length of the memory. Will be a multiple of [`PAGE_SIZE`]
    aligned_len: usize,
    /// The pointer to the Dma memory in the virtual address space.
    virt: *mut T,
}

// SAFETY: Dma owns its mapping exclusively, like Box<T>, so it is as Send/Sync as T.
unsafe impl<T: ?Sized + Send> Send for Dma<T> {}
unsafe impl<T: ?Sized + Sync> Sync for Dma<T> {}

impl<T> Dma<T> {
    /// [Dma] constructor that allocates and initializes a region of DMA memory with the page-aligned
    /// size and initial value of some T
    ///
    /// # Arguments
    /// 'value: T' - The initial value to write to the allocated region
    ///
    /// # Returns
    ///
    /// This function returns a [Result] containing the following:
    ///
    /// - A '[Ok] (`[Dma]<T>`)' containing the initialized region
    /// - An '[Err]' containing an error.
    pub fn new(value: T) -> Result<Self> {
        unsafe {
            let mut zeroed = Self::zeroed()?;
            zeroed.as_mut_ptr().write(value);
            Ok(zeroed.assume_init())
        }
    }

    /// [Dma] constructor that allocates and zeroizes a memory region of the page-aligned size of T
    ///
    /// # Returns
    ///
    /// This function returns a [Result] containing the following:
    ///
    /// - A '[Ok] (`[Dma]<[MaybeUninit]<T>>`)' containing the allocated and zeroized memory
    /// - An '[Err]' containing an error.
    pub fn zeroed() -> Result<Dma<MaybeUninit<T>>> {
        validate_dma_alignment(mem::align_of::<T>())?;
        let aligned_len = page_aligned_len(size_of::<T>())?;
        let (phys, virt) = alloc_and_map(aligned_len, &VIRTTOPHYS_HANDLE)?;
        Ok(Dma {
            phys,
            virt: virt.cast(),
            aligned_len,
        })
    }
}

impl<T> Dma<MaybeUninit<T>> {
    /// Assumes that possibly uninitialized DMA memory has been initialized, and returns a new
    /// instance of an object of type `[Dma]<T>`.
    ///
    /// # Returns
    /// - `[Dma]<T>` - The original structure without the [`MaybeUninit`] wrapper around its contents.
    ///
    /// # Safety
    /// - This is unsafe because it assumes that the memory stored within the `[Dma]<T>` is a valid
    ///   instance of T. If it isn't (for example -- if it was initialized with [`Dma::zeroed`]),
    ///   then the underlying memory may not contain the expected T structure.
    pub unsafe fn assume_init(self) -> Dma<T> {
        let Dma {
            phys,
            aligned_len,
            virt,
        } = self;
        mem::forget(self);

        Dma {
            phys,
            aligned_len,
            virt: virt.cast(),
        }
    }
}
impl<T: ?Sized> Dma<T> {
    /// Returns the physical address of the physical memory that this [Dma] structure references.
    ///
    /// # Returns
    /// [usize] - The physical address of the memory.
    pub fn physical(&self) -> usize {
        self.phys
    }

    /// Returns the address of the Dma memory in the virtual address space.
    ///
    /// # Returns
    /// [usize] - the address of the Dma memory in the virtual address space.
    pub fn virt_addr(&self) -> usize {
        self.virt as *mut u8 as usize
    }

    /// Orders CPU writes before the device is allowed to consume this buffer.
    ///
    /// Call this after updating DMA data/descriptors and before writing the
    /// controller doorbell or command register. For ARMv7 this pairs the
    /// Normal non-cacheable mapping with a `DMB SY`; cacheable kernel aliases
    /// are handled by the kernel when the physically-contiguous grant is made.
    pub fn sync_for_device(&self) {
        dma_write_barrier();
    }

    /// Orders CPU reads after the device has completed writing this buffer.
    ///
    /// Call this only after observing the device's completion status and before
    /// reading the DMA data. It does not poll or wait for device completion;
    /// the buffer must be accessed through its non-cacheable mapping only.
    pub fn sync_for_cpu(&self) {
        dma_read_barrier();
    }

    /// Returns the pointer to the Dma memory in the virtual address space.
    ///
    /// # Returns
    /// [*mut T] - the pointer to the Dma memory in the virtual address space.
    pub fn virt(&self) -> *mut T {
        self.virt
    }
}
// TODO: there should exist a "context" struct that drivers create at start, which would be passed
// to the respective functions
#[cfg(test)]
mod tests {
    use super::{page_aligned_len, validate_dma_alignment, PAGE_SIZE};

    #[test]
    fn page_alignment_rounds_up_without_changing_aligned_lengths() {
        assert_eq!(page_aligned_len(PAGE_SIZE).ok(), Some(PAGE_SIZE));
        assert_eq!(page_aligned_len(PAGE_SIZE + 1).ok(), Some(PAGE_SIZE * 2));
    }

    #[test]
    fn page_alignment_rejects_empty_and_overflowing_lengths() {
        assert!(page_aligned_len(0).is_err());
        assert!(page_aligned_len(usize::MAX).is_err());
        assert!(validate_dma_alignment(PAGE_SIZE * 2).is_err());
        assert!(validate_dma_alignment(PAGE_SIZE).is_ok());
    }
}

static VIRTTOPHYS_HANDLE: LazyLock<VirtaddrTranslationHandle> = LazyLock::new(|| {
    VirtaddrTranslationHandle::new().expect("failed to acquire virttophys translation handle")
});

impl<T> Dma<[T]> {
    /// Returns a [Dma] object containing a zeroized slice of T with a given count.
    ///
    /// # Arguments
    ///
    /// - 'count: [usize]' - The number of elements of type T in the allocated slice.
    pub fn zeroed_slice(count: usize) -> Result<Dma<[MaybeUninit<T>]>> {
        validate_dma_alignment(mem::align_of::<T>())?;
        let byte_len = count
            .checked_mul(size_of::<T>())
            .ok_or_else(|| libredox::error::Error::new(libredox::errno::EINVAL))?;
        let aligned_len = page_aligned_len(byte_len)?;
        let (phys, virt) = alloc_and_map(aligned_len, &VIRTTOPHYS_HANDLE)?;

        Ok(Dma {
            phys,
            aligned_len,
            virt: ptr::slice_from_raw_parts_mut(virt.cast(), count),
        })
    }

    /// Casts the slice from type T to type U.
    ///
    /// # Returns
    /// '`[DMA]<U>`' - A cast handle to the Dma memory.
    pub unsafe fn cast_slice<U>(self) -> Dma<[U]> {
        let Dma {
            phys,
            virt,
            aligned_len,
        } = self;
        core::mem::forget(self);

        Dma {
            phys,
            virt: virt as *mut [U],
            aligned_len,
        }
    }
}
impl<T> Dma<[MaybeUninit<T>]> {
    #[expect(clippy::missing_safety_doc, reason = "covered by link to item")]
    /// See [`Dma<MaybeUninit<T>>::assume_init`]
    pub unsafe fn assume_init(self) -> Dma<[T]> {
        let &Dma {
            phys,
            aligned_len,
            virt,
        } = &self;
        mem::forget(self);

        Dma {
            phys,
            aligned_len,
            virt: virt as *mut [T],
        }
    }
}

impl<T: ?Sized> Deref for Dma<T> {
    type Target = T;

    fn deref(&self) -> &T {
        unsafe { &*self.virt }
    }
}

impl<T: ?Sized> DerefMut for Dma<T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.virt }
    }
}

impl<T: ?Sized> Drop for Dma<T> {
    fn drop(&mut self) {
        unsafe {
            ptr::drop_in_place(self.virt);
            let _ = libredox::call::munmap(self.virt as *mut (), self.aligned_len);
        }
    }
}
