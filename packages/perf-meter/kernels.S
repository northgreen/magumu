/* Baseline x86-64/SSE2 kernels. System V ABI; no compiler loops. */
#include "workload_constants.h"
.section .pm_kernels,"ax",@progbits
.macro entry name
.globl \name
.type \name,@function
.p2align 4
\name:
.endm
.macro finish name
.size \name,.-\name
.endm

/* Each chain performs add, multiply, xor, logical shift per step. */
entry pm_integer_dep
 mov %rsi,%rax
1:
 add $3,%rax
 imul $5,%rax,%rax
 xor $7,%rax
 shr $1,%rax
 dec %rdi
 jnz 1b
 ret
finish pm_integer_dep

/* Four independently scheduled chains, returned as wrapping sum. */
entry pm_integer_ilp
 mov %rsi,%rax
 mov %rsi,%rcx
 mov %rsi,%rdx
 mov %rsi,%r8
1:
.irp reg,rax,rcx,rdx,r8
 add $3,%\reg
 imul $5,%\reg,%\reg
 xor $7,%\reg
 shr $1,%\reg
.endr
 dec %rdi
 jnz 1b
 add %rcx,%rax
 add %rdx,%rax
 add %r8,%rax
 ret
finish pm_integer_ilp

/* Normal evolving recurrence with separately rounded multiply and add. */
.macro floating name,suffix,factor,epsilon,load,seed,store,result,ilp
entry \name
 mov\suffix \factor(%rip),%xmm4
 mov\suffix \epsilon(%rip),%xmm5
 \load %\seed,%xmm0
 movaps %xmm0,%xmm1
 movaps %xmm0,%xmm2
 movaps %xmm0,%xmm3
1:
 mul\suffix %xmm4,%xmm0
 add\suffix %xmm5,%xmm0
.if \ilp
.irp reg,xmm1,xmm2,xmm3
 mul\suffix %xmm4,%\reg
 add\suffix %xmm5,%\reg
.endr
.endif
 dec %rdi
 jnz 1b
.if \ilp
 add\suffix %xmm1,%xmm0
 add\suffix %xmm2,%xmm0
 add\suffix %xmm3,%xmm0
.endif
 \store %xmm0,%\result
 ret
finish \name
.endm
floating pm_f32_dep,ss,.factor32,.epsilon32,movd,esi,movd,eax,0
floating pm_f32_ilp,ss,.factor32,.epsilon32,movd,esi,movd,eax,1
floating pm_f64_dep,sd,.factor64,.epsilon64,movq,rsi,movq,rax,0
floating pm_f64_ilp,sd,.factor64,.epsilon64,movq,rsi,movq,rax,1

/* Scalar and vector paths perform identical binary64 doubling. */
entry pm_scalar
 xor %rax,%rax
1:
 movsd (%rsi,%rax,8),%xmm0
 addsd %xmm0,%xmm0
 movsd %xmm0,(%rdi,%rax,8)
 inc %rax
 cmp %rdx,%rax
 jb 1b
 ret
finish pm_scalar
entry pm_sse2
 xor %rax,%rax
1:
 movupd (%rsi,%rax,8),%xmm0
 addpd %xmm0,%xmm0
 movupd %xmm0,(%rdi,%rax,8)
 add $2,%rax
 cmp %rdx,%rax
 jb 1b
 ret
finish pm_sse2

/* Branch-driven state transition: state=(state xor v)+(v or 3*v). */
entry pm_branch
 xor %rax,%rax
 xor %rcx,%rcx
1:
 mov (%rdi,%rcx,8),%rdx
 xor %rdx,%rax
 test $1,%dl
 jz 2f
 lea (%rdx,%rdx,2),%rdx
2:
 add %rdx,%rax
 inc %rcx
 cmp %rsi,%rcx
 jb 1b
 ret
finish pm_branch

/* One dependent index load per iteration; input is a single cycle. */
entry pm_chase
 mov %rdx,%rax
1:
 mov (%rdi,%rax,8),%rax
 dec %rsi
 jnz 1b
 ret
finish pm_chase

/* Small sets perform 64 complete scans inside one standard invocation. */
entry pm_copy
 mov $1,%r8d
 cmp $(PM_MEMORY_SMALL_LIMIT / 16),%rdx
 ja 3f
 mov $PM_MEMORY_SMALL_SWEEPS,%r8d
3:
 xor %rax,%rax
1:
 movsd (%rsi,%rax,8),%xmm0
 movsd %xmm0,(%rdi,%rax,8)
 inc %rax
 cmp %rdx,%rax
 jb 1b
 dec %r8d
 jnz 3b
 ret
finish pm_copy
entry pm_triad
 mov $1,%r8d
 cmp $(PM_MEMORY_SMALL_LIMIT / 24),%rcx
 ja 3f
 mov $PM_MEMORY_SMALL_SWEEPS,%r8d
3:
 xor %rax,%rax
1:
 movsd (%rdx,%rax,8),%xmm0
 addsd %xmm0,%xmm0
 addsd (%rsi,%rax,8),%xmm0
 movsd %xmm0,(%rdi,%rax,8)
 inc %rax
 cmp %rcx,%rax
 jb 1b
 dec %r8d
 jnz 3b
 ret
finish pm_triad

/* Locked increments implement sequentially consistent shared updates. */
entry pm_atomic
1:
 lock addq $1,(%rdi)
 dec %rsi
 jnz 1b
 ret
finish pm_atomic

/* Capacity-one acquire/release handoff, cancellable on every spin. */
entry pm_message
 xor %r8,%r8
 mov %edx,%r9d
 xor $1,%r9d
1:
 cmpl $0,(%rcx)
 jne 3f
 mov (%rdi),%rax
 cmp %rdx,%rax
 je 2f
 pause
 jmp 1b
2:
 mov %r9,(%rdi)
 inc %r8
 cmp %rsi,%r8
 jb 1b
3:
 mov %r8,%rax
 ret
finish pm_message

.section .rodata
.p2align 3
.factor64: .quad 0x3ff0000000000001
.epsilon64: .quad 0x3cb0000000000000
.factor32: .long 0x3f800001
.epsilon32: .long 0x34000000
.section .note.GNU-stack,"",@progbits
