# Init strong readiness dependencies

## Purpose

Init must distinguish a unit that was merely scheduled or spawned from a unit
that has actually satisfied its startup contract. This is required before a
storage-dependent service can safely mount the persistent H3 root filesystem.

The unit graph now supports two dependency classes:

- `requires`: mandatory readiness dependencies. The dependent unit is not
  started unless every required unit reaches `Ready`.
- `requires_weak`: best-effort startup ordering. Missing, failed, or
  condition-filtered weak dependencies do not block their owner.

Existing unit files that only declare `requires_weak` retain their behavior.

## Readiness state model

| State | Meaning | Satisfies `requires` |
| --- | --- | --- |
| `Pending` | Loaded and queued for startup | No |
| `Starting` | Startup operation is in progress | No |
| `Ready` | The unit's readiness contract succeeded | Yes |
| `Started` | An asynchronous process was spawned without a readiness contract | No |
| `Failed` | Loading, startup, or a required dependency failed | No |
| `Skipped` | A condition or explicit skip prevented startup | No |

A `Notify` service becomes ready only after its child writes the readiness
notification. A `Scheme` service becomes ready only after Init receives the
scheme file descriptor and successfully registers it in the current namespace.
A synchronous `Oneshot` service becomes ready only after it exits successfully.
A target becomes ready after its required dependencies are ready.

`OneshotAsync` only confirms that process creation succeeded. It is recorded as
`Started` and cannot be named in `requires`. Legacy script units that contain
`nowait` commands have the same restriction.

## Failure and cycle behavior

Strong dependencies are loaded recursively and checked before jobs are queued.
A missing or malformed strong dependency fails its owner. A cycle made entirely
of strong edges fails every unit in that cycle and its dependent chain. Weak
dependencies remain best-effort, including weak and mixed weak/strong cycles;
the scheduler uses dependency-first queue order but does not wait for weak
readiness.

A strong dependency whose architecture or board condition is not met becomes
`Skipped`. Its dependent then fails closed instead of starting without the
required provider. The existing `condition_board` implementation still reads
compile-time `option_env!("BOARD")`; this change does not claim runtime-DTB
board detection. Before enabling H3-specific units, the image build must set
`BOARD=orangepi-pc` consistently or board selection must be moved to runtime
DTB discovery.

Startup failures propagate from service execution to the scheduler:

- process spawn errors;
- Notify EOF or pipe errors before notification;
- Scheme readiness handshake, namespace lookup, or scheme-registration errors;
- non-zero synchronous Oneshot exit status;
- failed legacy-script commands.

An asynchronous service is not killed or waited on as part of this contract.
Its successful spawn is not represented as readiness. For H3 storage, the
future `sunxi-mmc` daemon must publish its disk scheme only after controller
initialization, card discovery, and capacity detection succeed; the Init
`Scheme` handshake then completes namespace registration before dependents run.

## Unit-file example

A future H3 storage consumer can express the required contract as:

```toml
[unit]
description = "Persistent H3 root filesystem"
default_dependencies = false
requires = ["sunxi-mmc.service"]

[service]
cmd = "redoxfs"
args = ["--uuid", "$REDOXFS_UUID", "file", "$REDOXFS_BLOCK"]
type = "oneshot"
```

This example documents the intended ordering only. The common rootfs service is
not changed to require `sunxi-mmc.service` by this work: the H3 provider and
native MMC service must exist, publish the disk scheme, and be selected for the
correct board before that wiring is enabled.

## Validation

The Init tests cover:

- parsing every regular file in both production directories, `init.initfs.d/` and `init.d/`, including instantiated forms of unit templates;
- loading the real initfs startup closure in the same order used by `main()`, including the early logger and runtime target;
- verifying the dependency-first order `00_runtime.target` → `40_drivers.target` → `50_rootfs.service` → `90_initfs.target`;
- resolving the dependency closure of every non-template unit loaded after `switch_root()`;
- simulating the multi-phase startup flow across `switch_root()`, ensuring scheduler readiness state is preserved and the runtime target is not restarted;
- rejecting malformed legacy script units when they are required dependencies;
- dependency-first ordering;
- missing strong dependency failure;
- all-strong dependency cycle rejection;
- mixed weak/strong cycle scheduling without weakening the strong edge;
- missing weak dependency compatibility;
- rejection of `OneshotAsync` as a strong readiness provider;
- condition-filtered required unit blocking its dependent;
- service spawn failure propagation;
- Notify success and EOF failure;
- synchronous Oneshot non-zero exit failure;
- asynchronous spawn being distinguished from readiness;
- propagation of a non-zero synchronous Oneshot exit through the scheduler, blocking a strong dependent.

Host-only process handshake tests are gated to Linux. The Scheme registration
path is compiled with the Init crate but requires a running Redox namespace for
an end-to-end registration test. No H3 MMC or persistent-rootfs behavior is
claimed by this Init change.
