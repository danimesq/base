# Base

Repository containing fundamental userspace system components and device drivers for Redox OS.

The canonical source for Redox userspace drivers is this repository. Driver code lives in the `drivers/` directory below; that directory is part of this repository, not a standalone repository. The former standalone `redox-os/drivers` repository is archived and must not be used as the current development location.

## Security

- [Security Hardening Mindset](docs/SECURITY_HARDENING_MINDSET.md): defensive engineering baseline for threat modeling, hostile inputs, privilege boundaries, DMA, storage, concurrency, adversarial testing, and security-focused reviews.

You can see what each component does in the following list:

- audiod : Daemon used to process the sound drivers audio
- bootstrap : First code that the kernel executes, responsible for spawning the init daemon
- daemon : Redox daemon library
- drivers : Userspace device drivers and shared driver libraries (see [drivers/README.md](drivers/README.md))
- init : Daemon used to start most system components and programs
- initfs : Filesystem with the necessary system components to run RedoxFS
- ipcd : Daemon used for inter-process communication
- logd : Daemon used to log system components and daemons
- netstack : Daemon used for networking
- ptyd : Daemon used for pseudo-terminal
- ramfs : RAM filesystem
- randd : Daemon used for random number generation
- zerod : Daemon used to discard all writes and fill read buffers with zero
- selftests : Driver selftests

## How To Contribute

To learn how to contribute you need to read the following document:

- [CONTRIBUTING.md](https://gitlab.redox-os.org/redox-os/redox/-/blob/master/CONTRIBUTING.md)

For driver contributions, read the [drivers contribution and architecture guide](drivers/README.md). Make changes in this repository under `drivers/`; do not use the archived standalone `redox-os/drivers` repository.

## Development

To learn how to do development with these system components inside the Redox build system you need to read the [Build System](https://doc.redox-os.org/book/build-system-reference.html) and [Coding and Building](https://doc.redox-os.org/book/coding-and-building.html) pages.

### How To Build

It is recommended to build this system component via the Redox build system, you can learn how to do it on the [Building Redox](https://doc.redox-os.org/book/podman-build.html) page.

To build and test outside the build system, [install redoxer](https://doc.redox-os.org/book/ci.html) then use `check.sh` script to build or test:

- `./check.sh` - Check build for x86_64
- `./check.sh --arch=ARCH` - Check build for specific ARCH (`aarch64`, `i586`, `riscv64gc`)
- `./check.sh --all` - Check build for all ARCH
- `./check.sh --test` - Check the base system boots up on x86_64
- `make test-selftests` - Run all driver selftests under `selftests/`
- `make test-virtio-fs` - Run the virtio-fsd selftest

You can also use `make install` to inspect the content on `./sysroot`, or `make test-gui` to test booting with orbital interactively.
