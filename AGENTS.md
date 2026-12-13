# Repository Guidance

## Canonical ownership of userspace drivers

This repository is the canonical home for Redox userspace system components and device drivers.

- Implement and maintain Redox userspace device drivers under `drivers/` in this repository.
- The `drivers/` directory is part of this repository. It is not a separate Git repository.
- The former standalone `redox-os/drivers` repository is archived. Do not treat it as the active source of drivers, recommend cloning it for current development, or create new driver work there.
- When instructions or search results mention a standalone `drivers` repository, verify whether they are historical before acting.

## Component boundaries

- `base`: userspace daemons, device drivers, driver libraries, and hardware-facing userspace services.
- `kernel`: kernel-space mechanisms and interfaces required by the operating system, including memory management, interrupts, scheduling, and system calls.
- `redox`: operating-system build system, recipes, packages, and integration.

For a new Redox userspace hardware driver, start in `drivers/` here. Use the existing driver architecture and interfaces documented in [drivers/README.md](drivers/README.md). Do not move kernel-space functionality into a userspace driver or assume every hardware-related change belongs in this repository.

## Source-of-truth rule

Prefer the current repository contents and current build recipes over stale search results, old instructions, archived repositories, or similarly named directories. If ownership is unclear, inspect the relevant component and its current build integration before editing.
