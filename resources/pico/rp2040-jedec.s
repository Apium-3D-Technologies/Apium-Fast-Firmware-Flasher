/* RP2040 PICOBOOT RAM helper, run after EXIT_XIP.
 * Send only Read JEDEC ID (9Fh) to the onboard QSPI device.
 * Preserve QSPI_SS_CTRL and return four response bytes, a success flag,
 * and the SYSINFO CHIP_ID register.
 * Regenerate with llvm-mc --triple=thumbv6m-none-eabi --filetype=obj
 * followed by llvm-objcopy -O binary --only-section=.text.
 */
.syntax unified
.cpu cortex-m0plus
.thumb
.section .text
.thumb_func
entry:
    push {r4-r7, lr}
    adr r5, result
    ldr r0, =0x40000000         /* SYSINFO CHIP_ID */
    ldr r1, [r0]
    str r1, [r5, #8]
    ldr r4, =0x4001800c         /* IO_QSPI SS_CTRL */
    ldr r6, =0x18000000         /* SSI base */
    ldr r7, [r4]
    movs r2, #0
    str r2, [r5, #4]
    movs r0, #3
    lsls r0, r0, #8
    mov r1, r7
    bics r1, r0
    movs r0, #2
    lsls r0, r0, #8
    orrs r1, r0
    str r1, [r4]               /* CS low */
    movs r2, #4
    movs r0, #0x9f
transfer:
    str r0, [r6, #0x60]        /* SSI DR0 */
    movs r3, #128
    lsls r3, r3, #4
wait_rx:
    ldr r1, [r6, #0x28]        /* SSI SR */
    lsls r1, r1, #28           /* RFNE flag */
    bmi receive
    subs r3, r3, #1
    bne wait_rx
    b done
receive:
    ldr r1, [r6, #0x60]
    strb r1, [r5]
    adds r5, r5, #1
    movs r0, #0
    subs r2, r2, #1
    bne transfer
    movs r1, #1
    str r1, [r5]
done:
    str r7, [r4]
    pop {r4-r7, pc}
.ltorg
.p2align 2
result:
    .space 12
