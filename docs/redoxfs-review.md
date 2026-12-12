# 🌈 RedoxFS repository and ARMv7 integration review

**Review date:** 2026-12-12  
**Repository inspected:** `danimesq/redoxfs`  
**Default branch:** `main`  
**Reviewed revision:** `581378a4d6f4e2750478c1d010a65cdaca24cf03`  
**Related repository:** `danimesq/base`  
**Purpose:** document the current RedoxFS architecture and the integration work implied by the ARMv7 userspace audit. This is a source review, not a code change to RedoxFS.

## 🌈 Repository state

The profile repository resolves to `danimesq/redoxfs` (GitHub repository names are case-insensitive). Its default branch is `main`, and the inspected head is the 2026-12-03 merge commit above.

The repository is the RedoxFS filesystem implementation, described by its README as Redox OS's default filesystem, inspired by ZFS and adapted to a microkernel architecture. The README advertises Linux/FUSE compatibility, copy-on-write, data/metadata checksums, transparent encryption and Unix file attributes. Those are project claims; this review did not independently benchmark or revalidate every advertised feature.

## 🌈 Core filesystem design

### 1. On-disk format and block model

- `src/lib.rs` defines a 4 KiB `BLOCK_SIZE`, `RECORD_LEVEL = 5`, a 128 KiB record size, the `RedoxFS\0` signature and on-disk `VERSION = 8`.
- `src/header.rs` defines a 4 KiB header and `HEADER_RING = 256`. The header stores the filesystem UUID, size, generation, tree/allocator/release pointers and key slots.
- `src/block.rs` encodes a block index and metadata in a 64-bit `BlockAddr`; `BlockPtr` stores the address together with a 64-bit SeaHash checksum.
- `src/filesystem.rs` exposes the generic `FileSystem<D: Disk>` over the `Disk` abstraction. Opening scans for a valid header, selects the newest valid generation in the header ring, configures encryption, and rebuilds allocator state.
- `src/transaction.rs` contains the transaction and allocation/update machinery. Mutations are performed through filesystem transactions, with commit/cleanup handling.

The library is conditionally `no_std` when the `std` feature is disabled. The command-line tools and mount adapters, however, are gated behind `std`.

### 2. Disk abstraction and cache

- `src/disk/mod.rs` defines the async `Disk` trait with block reads, writes, batched writes and disk-size queries.
- Available backends include file, memory, sparse and, on RedoxOS, ring-based I/O.
- `src/disk/cache.rs` implements `DiskCache`, a 16 MiB block cache with FIFO eviction.
- The cache is used by the mount binary: `src/bin/mount.rs` constructs `FileSystem<DiskCache<DynDisk>>`.
- Cache writes are write-through: the inner disk is written before cache entries are updated. The implementation contains TODOs about avoiding writes for unchanged blocks. This is not a write-back/delayed-commit cache.
- On RedoxOS, the mount binary attempts to open a `uring` handle and construct `DiskRing`; if that is unavailable, it falls back to `DiskFile`.

**Integration implication:** the generic disk trait is the natural boundary for a new block-device adapter. The RedoxOS-specific `DiskRing` backend is not the same thing as a VirtIO transport driver: the OS must first expose a usable block device/scheme, and the filesystem process then opens that device through the existing Redox path.

### 3. RedoxOS mount adapter

- `src/mount/mod.rs` selects the Redox adapter when `target_os = "redox"`; non-Redox builds select FUSE when the `fuse` feature is enabled.
- `src/mount/redox/mod.rs` creates a Redox scheme socket, registers a synchronous scheme and services requests through `handle_sync`.
- The same adapter handles send-fd, close and detach requests, and runs filesystem cleanup on unmount.
- The source explicitly notes that asynchronous file I/O is not yet supported by this scheme loop.
- `src/mount/redox/scheme.rs` implements the filesystem scheme operations and resource/handle management.
- `src/mount/redox/resource.rs` implements file/directory resources, including reads, writes, mappings, metadata and directory enumeration.

**Integration implication:** RedoxFS already has a RedoxOS userspace filesystem adapter. ARMv7 support is not primarily a new filesystem protocol problem; it depends on the Redox kernel/userspace ABI, a working storage scheme, correct DMA/device support below it, and a RedoxFS binary built for the target.

### 4. Bootloader and encrypted-root relationship

- `src/bin/mkfs.rs` accepts `redoxfs-mkfs [--encrypt] DISK [BOOTLOADER]`.
- When a bootloader path is supplied, the tool reads it and passes its bytes to `FileSystem::create_reserved`.
- `create_reserved` writes the reserved bytes at the start of the disk, padded to a block boundary, before creating the filesystem data structures.
- On RedoxOS, `src/bin/mount.rs` can read `REDOXFS_PASSWORD_ADDR` and `REDOXFS_PASSWORD_SIZE`, map the corresponding physical-memory range and retrieve the bootloader-provided password.

The README states that disk encryption is supported by the Redox bootloader, including loading the kernel from an encrypted partition. The code paths above show the reserved-bootloader-data and password handoff mechanisms, but this review does not validate a complete encrypted ARMv7 boot.

## 🌈 Branch review

The repository has a `write-caching` branch at `219a77c27f561ad56a81a18a631c4ffe4762c528`. Compared with `main` at the reviewed revision, GitHub reports the branch as diverged, one commit ahead and 85 commits behind, with a single commit titled **Write caching for mount handlers** (2026-05-07).

That commit introduces a `TxWrapper` with a one-second sync interval and a 64-block write-cache limit, and changes the FUSE/Redox mount handlers to use it. The implementation itself includes a TODO to make timeout synchronization automatic. Given the divergence, this branch should be treated as historical experimental work, not merged wholesale into current `main`. Its transaction-wrapper concept can be evaluated separately against the current transaction API and the Redox scheme's synchronous request loop.

## 🌈 Build and test surface

- `Cargo.toml` declares package version `0.9.1`, Rust edition 2024, and separate binaries for mount, archive, clone, mkfs and resize.
- Default features include `std`, logging and FUSE.
- The Redox target dependency set includes Redox-specific scheme and buffer-pool crates; FUSE is configured for non-Redox targets.
- `.gitlab-ci.yml` contains Linux and Redox build/test jobs. Linux tests run serially, with a comment noting possible FUSE races. The Redox job uses `redoxer`.
- `test.sh` exercises Redox tests, no-default-features library tests, default library tests, image creation, mounting and basic file operations.

No build or test command was executed during this remote source review. CI configuration and test scripts were inspected, not run.

## 🌈 Suggested ARMv7 integration sequence

1. Finish and freeze the bootloader-to-kernel handoff contract for ARMv7, including FDT, memory map and cache/MMU state.
2. Bring up the ARMv7 Redox kernel and confirm the userspace syscall/scheme ABI used by RedoxFS.
3. Implement the platform's storage transport and expose a block-device scheme. For QEMU ARM `virt`, account for VirtIO-MMIO rather than assuming the existing PCI-only path is sufficient.
4. Confirm the RedoxFS mount binary can open the resulting disk scheme. Its current Redox path already supports the `DiskRing` optimization with a `DiskFile` fallback, subject to the kernel's available interfaces.
5. Build the RedoxFS binary and required dependencies for the ARMv7 Redox target. The crate's `no_std` core is useful for library-level portability, but it does not replace the `std`-based mount process.
6. Validate unencrypted filesystem creation/mount/read/write/unmount first. Test bootloader-reserved data and encrypted-root password handoff separately after the basic storage path is stable.

## 🌈 Conclusions

RedoxFS is a substantial, existing filesystem implementation with a Redox-specific scheme adapter and a generic async block-device abstraction. It should be integrated after the ARMv7 kernel exposes a stable storage scheme, not rewritten as part of the ARMv7 port.

The immediate dependency chain is:

`ARMv7 boot handoff → Redox kernel/userspace ABI → DT/device discovery → storage transport/driver → block scheme → RedoxFS mount process → root filesystem`

This document records source inspection only. No RedoxFS source files, branches or runtime behavior were changed.
