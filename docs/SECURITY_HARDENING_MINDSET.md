# Security Hardening Mindset for Redox Development

> Security is an engineering constraint, not a final review phase. Every component must be designed with hostile inputs, compromised peers, malicious or malfunctioning devices, corrupted persistent state, races, and unexpected failure in mind.

This guide defines a defensive development mindset for Redox components. It is a baseline for design, implementation, review, and testing. It does not claim that following a checklist makes software vulnerability-free.

## 1. Start with an adversarial model

Before implementing a feature, identify:

- **Assets:** memory, kernel state, filesystem contents, credentials, keys, device state, IPC endpoints, boot integrity, and availability.
- **Trust boundaries:** kernel/userspace, scheme boundaries, process boundaries, device/driver boundaries, firmware/bootloader/kernel hand-offs, disk/network input, and privilege transitions.
- **Attacker capabilities:** malformed input, repeated requests, timing manipulation, process crashes, stale or replayed data, device malfunction, DMA, resource exhaustion, and control of any peer that the component does not explicitly trust.
- **Security properties:** confidentiality, integrity, authenticity, isolation, availability, and recovery behavior.

Do not assume that an input is trustworthy because it comes from firmware, a device, another Redox process, a filesystem, a configuration file, or a component maintained by the same project. Trust must be explicit and scoped.

## 2. Treat every boundary as hostile

Validate data at the point where it crosses a trust boundary, even when an earlier layer also validates it.

- Check lengths, offsets, alignment, ranges, versions, tags, flags, identifiers, and state transitions.
- Use checked arithmetic for sizes, offsets, counts, and address calculations. Reject overflow, truncation, underflow, and out-of-range conversions.
- Bound allocations, recursion, queue depth, request size, retries, and execution time. Avoid attacker-controlled unbounded work.
- Reject malformed, ambiguous, unsupported, or inconsistent input. Do not continue with partially initialized state.
- Avoid parsing the same bytes under inconsistent interpretations in different layers.
- Treat strings, paths, symlinks, environment values, metadata, and device-reported capabilities as untrusted.

A parser should prove that every read is inside the validated input region before performing it. A successful parse must mean the complete structure satisfies its invariants, not merely that a recognizable prefix was found.

## 3. Prefer fail-closed behavior and explicit recovery

- On security-relevant uncertainty, deny the operation or enter a known-safe state.
- Do not silently downgrade security, disable validation, or fall back to a weaker backend after detecting malformed or contradictory security-critical state.
- Distinguish absence from corruption, permission denial, timeout, and unsupported features. Fallback is appropriate only for explicitly documented absence or compatibility cases.
- Make retries finite and state transitions explicit. Ensure a failed operation cannot leave a resource appearing ready.
- Recovery paths must receive the same scrutiny as normal paths. Reset, rollback, reinitialization, and cleanup code are security-sensitive.
- Preserve availability where safe, but never trade memory safety, isolation, or integrity for a misleading success signal.

## 4. Enforce least privilege and isolation

- Give each process, driver, scheme, and service only the authority it needs.
- Keep privileged operations behind narrow interfaces with explicit authorization.
- Validate permissions on every relevant operation; do not rely on a previous check when state can change (TOCTOU).
- Avoid ambient authority and implicit trust based only on process identity, path names, or caller-supplied metadata.
- Separate parsing, policy decisions, and privileged effects so untrusted data cannot directly trigger arbitrary privileged actions.
- Ensure errors do not leak secrets or internal state that enables further attacks.

## 5. Treat hardware and DMA as adversarial interfaces

A device can be buggy, compromised, incorrectly described by firmware, or malicious. A driver must not assume that hardware follows the happy path.

- Validate descriptor ownership, queue indices, lengths, alignment, and all device-provided values.
- Define memory ownership and synchronization precisely. Use the architecture-appropriate barriers and cache maintenance; volatile alone is not a synchronization policy.
- Keep DMA buffers bounded and valid for the complete device-access window. Do not free, reuse, or expose memory while a device may still access it.
- Use IOMMU isolation where available; do not imply that software checks alone prevent arbitrary DMA.
- Apply timeouts, reset handling, queue shutdown, and fail-closed behavior after transport errors.
- Validate MMIO ranges and register values; preserve reserved bits where required and avoid unsafe read-modify-write assumptions.
- Do not publish driver or Scheme readiness until initialization, resource validation, and failure handling are complete.

For boot and device-tree code, treat DTBs, ACPI tables, firmware descriptions, phandles, register ranges, interrupts, clocks, resets, and DMA properties as untrusted input. Validate the blob bounds and every referenced resource before use.

## 6. Rust and unsafe code require written invariants

Rust reduces classes of memory-safety bugs, but it does not remove the need for security reasoning.

- Keep unsafe blocks small and local. Document the exact safety invariants next to each block.
- Review raw pointers, FFI, MMIO, DMA, shared memory, atomics, and manual allocation as trust-boundary code.
- Do not use unsafe to bypass ownership or lifetime problems without proving the replacement invariant.
- Check integer conversions and pointer arithmetic before dereferencing.
- Avoid data races and aliasing violations, including those involving devices and memory shared with the kernel.
- Prefer safe abstractions that make invalid states difficult to represent.

An unsafe block without a clear invariant is an unresolved security question, not merely a style issue.

## 7. Persistent storage and filesystems are attacker-controlled input

- Assume disk images and on-disk metadata can be truncated, corrupted, replayed, reordered, or crafted by an attacker.
- Validate every block address, extent, length, tree link, checksum field, and metadata reference before following it.
- Prevent integer overflow, out-of-bounds access, resource-exhaustion loops, and inconsistent metadata updates.
- Design writes for crash consistency. Define what happens after power loss between every persistence step.
- Distinguish checksums (corruption detection) from cryptographic authentication. Encryption alone does not guarantee integrity.
- Use authenticated encryption and established cryptographic constructions where appropriate; define nonce uniqueness, key lifecycle, rollback behavior, and error handling.
- Never expose partially validated filesystem state as trusted state.

## 8. Concurrency, IPC, and state machines

- Assume requests can arrive concurrently, repeatedly, out of order, or after a peer has restarted.
- Define ownership, synchronization, lock ordering, cancellation, and shutdown behavior.
- Protect against TOCTOU, double completion, stale handles, replay, reentrancy, and use-after-free.
- Make state machines explicit and reject impossible transitions.
- Ensure a timeout or cancellation cannot leave background work operating on released memory or revoked authority.
- Authenticate and authorize IPC operations at the receiving boundary; do not trust caller-provided claims.

## 9. Cryptography, secrets, and logs

- Prefer maintained, reviewed cryptographic libraries and protocols over custom primitives.
- Use a cryptographically secure random source for keys, nonces, and security tokens.
- Define key generation, storage, access, rotation, destruction, and backup behavior.
- Use constant-time primitives for secret-dependent comparisons when required by the threat model.
- Do not log passwords, private keys, tokens, decrypted payloads, or sensitive personal data.
- Make security-relevant failures observable without disclosing secrets. Rate-limit attacker-triggerable logs where necessary.

## 10. Test the hostile path, not only the happy path

For each boundary and state machine, test:

- Empty, truncated, oversized, malformed, duplicated, contradictory, and unknown-version inputs.
- Integer boundaries, overflow, alignment errors, invalid indices, and invalid references.
- Repeated, concurrent, reordered, cancelled, timed-out, and replayed operations.
- Partial I/O, short reads/writes, device removal, reset failure, and power-loss interruption.
- Resource exhaustion and recovery after failure.
- Permission-denied and cross-boundary access attempts.

Use property tests, fuzzing, fault injection, model-based tests, and architecture-specific tests where practical. Run Miri, sanitizers, static analysis, and compiler checks when supported by the target. A test that only exercises valid input is not sufficient for a parser, driver, filesystem, or privileged interface.

## 11. Review checklist for every security-relevant change

Before merging, reviewers should be able to answer:

1. What is the trust boundary and what can an attacker control?
2. Which invariants must always hold, and where are they enforced?
3. Can sizes, offsets, indices, pointers, or resource counts overflow or escape their bounds?
4. What happens on malformed input, timeout, partial failure, reset failure, and restart?
5. Can concurrency or a state change invalidate an earlier authorization or validation?
6. Does this code cross a privilege boundary, expose a capability, or touch DMA/MMIO?
7. Are secrets kept out of logs and error messages?
8. Which adversarial tests demonstrate rejection and safe recovery?
9. Does documentation describe the actual implementation and its limits?

If these questions cannot be answered, record the uncertainty and resolve it before treating the component as hardened.

## 12. Security claims must match evidence

Use precise language:

- A passing unit test proves only the tested behavior.
- A successful build proves compilation, not runtime safety.
- A QEMU boot does not prove behavior on physical hardware.
- A checksum does not prove authenticity.
- An IOMMU being present does not prove it is correctly configured.
- A hardened code path does not establish that the whole subsystem is secure.

Document target, configuration, test method, evidence, and known limitations. Never convert an untested assumption into a security guarantee.

---

## Adoption tracker

The shared guidance is introduced in danimesq/base by this pull request. Each repository still needs a locally maintained, component-specific security guide or an explicit link to this document, plus a review checklist adapted to its own attack surface.

| Repository | Documentation status |
|---|---|
| [danimesq/base](https://github.com/danimesq/base) | **Shared baseline added in this PR.** Component-specific adoption and driver review checklists remain pending. |
| [danimesq/bootloader](https://github.com/danimesq/bootloader) | **Pending.** Add boot-chain threat model, firmware/input validation rules, image and partition bounds, cryptographic verification, downgrade/recovery policy, and architecture-specific review checklist. |
| [danimesq/redoxfs](https://github.com/danimesq/redoxfs) | **Pending.** Add hostile-disk threat model, metadata/parser invariants, crash consistency, authentication/encryption boundaries, key handling, and fuzz/fault-injection expectations. |

Status means documentation adoption only. It is not a security audit result, and the absence of a guide does not establish that a repository has no existing security controls.
