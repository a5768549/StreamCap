// PTX is compiled locally by the CUDA driver. One thread per NV12 byte in the
// caption band. Overlay stores (premultiplied component, inverse alpha).
// The UV plane uses 128 as its neutral element; Y uses 0.
R"ptx(
.version 6.4
.target sm_52
.address_size 64
.visible .entry blend(.param .u64 dst, .param .u64 layer, .param .u32 pitch,
                     .param .u32 width, .param .u32 height, .param .u32 top,
                     .param .u32 band) {
.reg .b32 %r<26>;
.reg .b64 %d<8>;
.reg .pred %p<2>;
ld.param.u64 %d0,[dst];
ld.param.u64 %d1,[layer];
ld.param.u32 %r0,[pitch];
ld.param.u32 %r1,[width];
ld.param.u32 %r2,[height];
ld.param.u32 %r3,[top];
ld.param.u32 %r4,[band];
mov.u32 %r5,%ctaid.x;
mov.u32 %r6,%tid.x;
mad.lo.u32 %r7,%r5,128,%r6;
setp.ge.u32 %p0,%r7,%r1;
@%p0 bra DONE;
mov.u32 %r8,%ctaid.y;
mad.lo.u32 %r9,%r8,%r1,%r7;
mad.wide.u32 %d2,%r9,2,%d1;
ld.global.u8 %r10,[%d2];
ld.global.u8 %r11,[%d2+1];
setp.eq.u32 %p0,%r11,255;
@%p0 bra DONE;
setp.ge.u32 %p1,%r8,%r4;
selp.u32 %r12,128,0,%p1;
add.u32 %r13,%r8,%r3;
shr.u32 %r14,%r3,1;
add.u32 %r14,%r14,%r2;
sub.u32 %r15,%r8,%r4;
add.u32 %r14,%r14,%r15;
selp.u32 %r16,%r14,%r13,%p1;
mad.lo.u32 %r17,%r16,%r0,%r7;
cvt.u64.u32 %d3,%r17;
add.u64 %d4,%d0,%d3;
ld.global.u8 %r18,[%d4];
sub.s32 %r19,%r18,%r12;
mad.lo.s32 %r20,%r19,%r11,32640;
div.u32 %r21,%r20,255;
sub.s32 %r21,%r21,128;
add.s32 %r22,%r10,%r21;
min.s32 %r23,%r22,255;
max.s32 %r24,%r23,0;
st.global.u8 [%d4],%r24;
DONE:
ret;
}
)ptx"
