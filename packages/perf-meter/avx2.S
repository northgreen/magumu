/* AVX2 is isolated from the baseline translation units. */
.section .pm_kernels,"ax",@progbits
.globl pm_avx2
.type pm_avx2,@function
.p2align 4
pm_avx2:
 xor %rax,%rax
1:
 vmovupd (%rsi,%rax,8),%ymm0
 vaddpd %ymm0,%ymm0,%ymm0
 vmovupd %ymm0,(%rdi,%rax,8)
 add $4,%rax
 cmp %rdx,%rax
 jb 1b
 vzeroupper
 ret
.size pm_avx2,.-pm_avx2
.section .note.GNU-stack,"",@progbits
