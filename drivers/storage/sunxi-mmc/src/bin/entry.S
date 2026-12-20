.syntax unified
.arm

.section .text._start, "ax", %progbits
.align 2
.global _start
.type _start, %function
_start:
    cpsid if
    ldr sp, =__stack_top
    bl qemu_probe_main

    /* ADP_Stopped_ApplicationExit on success, ADP_Stopped_RunTimeError on failure. */
    cmp r0, #0
    ldreq r1, =0x00020026
    ldrne r1, =0x00020023
    mov r0, #0x18
    svc #0x123456

1:
    wfi
    b 1b
.size _start, . - _start

.align 2
.global qemu_probe_write0
.type qemu_probe_write0, %function
qemu_probe_write0:
    mov r1, r0
    mov r0, #0x04
    svc #0x123456
    bx lr
.size qemu_probe_write0, . - qemu_probe_write0
