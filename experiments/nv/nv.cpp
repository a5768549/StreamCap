// Windows x64 ABI bridge. Numeric definitions and layout come from NVIDIA's
// Video Codec SDK 13 headers, never hand-written offsets. No FFmpeg runtime.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <new>
#include "dynlink_cuda.h"
#include "dynlink_nvcuvid.h"
#include "nvEncodeAPI.h"

using Sink = int (*)(void*,const unsigned char*,uint32_t,int64_t);
using Paint = int (*)(void*,uint32_t,const unsigned char**,uint32_t*);
#define DRV(X) t##X* X = nullptr
#define CHECK(call) do { int e_ = (int)(call); if(e_) {fprintf(stderr,"%s: status %d\n", #call,e_);return false;} } while(0)
#define BIND(module, sym) do {sym=reinterpret_cast<decltype(sym)>(GetProcAddress(module,#sym));if(!sym){fprintf(stderr,"missing %s\n",#sym);return false;}}while(0)
struct Driver {
    HMODULE cuda=nullptr, dec=nullptr, enc=nullptr;
    DRV(cuInit); DRV(cuDeviceGet); DRV(cuDeviceGetName); DRV(cuCtxCreate_v2); DRV(cuCtxDestroy_v2);
    DRV(cuMemAllocPitch_v2); DRV(cuMemFree_v2); DRV(cuMemcpy2DAsync_v2);
    DRV(cuStreamCreate); DRV(cuStreamDestroy_v2);
    DRV(cuEventCreate); DRV(cuEventRecord); DRV(cuEventSynchronize); DRV(cuEventDestroy_v2);
    DRV(cuvidGetDecoderCaps); DRV(cuvidCreateDecoder); DRV(cuvidDestroyDecoder);
    DRV(cuvidCreateVideoParser); DRV(cuvidParseVideoData); DRV(cuvidDestroyVideoParser);
    DRV(cuvidDecodePicture); DRV(cuvidMapVideoFrame64); DRV(cuvidUnmapVideoFrame64);
    DRV(cuModuleLoadData); DRV(cuModuleGetFunction); DRV(cuModuleUnload);
    DRV(cuMemAlloc_v2); DRV(cuMemcpyHtoD_v2); DRV(cuLaunchKernel); DRV(cuStreamSynchronize);
    CUmodule module=nullptr; CUfunction kernel=nullptr; CUdeviceptr atlas=0;
    unsigned band=0,expected=0,seen=0,step=0,parts=1;
    unsigned kbps=6000;
    const int64_t* times=nullptr;const unsigned char* repeats=nullptr;
    Paint paint=nullptr;void* chat=nullptr;
    CUcontext context=nullptr; CUvideoparser parser=nullptr; CUvideodecoder decoder=nullptr;
    NV_ENCODE_API_FUNCTION_LIST api{}; void* encoder=nullptr;
    static constexpr unsigned DEPTH=6;
    bool async=true;
    HANDLE eos=nullptr;
    CUstream stream=nullptr;
    unsigned submitted=0,mappedFrames=0,cuts=0;
    struct Slot {
        NV_ENC_OUTPUT_PTR bitstream=nullptr;
        NV_ENC_REGISTERED_PTR resource=nullptr;
        NV_ENC_INPUT_PTR mapped=nullptr;
        CUdeviceptr frame=0;
        size_t pitch=0;
        uint64_t ts=0;
        CUdeviceptr input=0;
        CUevent ready=nullptr;
        HANDLE done=nullptr;
        bool busy=false;
    } slots[DEPTH];
    unsigned w=0,h=0,fps=0,idx=0,read=0;
    Sink emit=nullptr;void* user=nullptr;bool failed=false;
    ~Driver(){
        if(stream)cuStreamSynchronize(stream);
        if(parser) cuvidDestroyVideoParser(parser);
        if(encoder){
            release(eos);
            for(auto& slot:slots){
                if(slot.busy && slot.done)WaitForSingleObject(slot.done,2000);
                release(slot.done);
                if(slot.mapped)api.nvEncUnmapInputResource(encoder,slot.mapped);
                if(slot.resource)api.nvEncUnregisterResource(encoder,slot.resource);
                if(slot.bitstream)api.nvEncDestroyBitstreamBuffer(encoder,slot.bitstream);
            }
            api.nvEncDestroyEncoder(encoder);
        }
        for(auto& slot:slots){
            if(slot.ready)cuEventDestroy_v2(slot.ready);
            if(slot.frame)cuMemFree_v2(slot.frame);
            if(slot.input)cuvidUnmapVideoFrame64(decoder,slot.input);
        }
        if(stream)cuStreamDestroy_v2(stream);
        if(decoder)cuvidDestroyDecoder(decoder);
        if(atlas)cuMemFree_v2(atlas);
        if(module)cuModuleUnload(module);
        if(context)cuCtxDestroy_v2(context);
        if(enc)FreeLibrary(enc);if(dec)FreeLibrary(dec);if(cuda)FreeLibrary(cuda);
    }
    bool open(){
        cuda=LoadLibraryExW(L"nvcuda.dll",nullptr,LOAD_LIBRARY_SEARCH_SYSTEM32);
        dec=LoadLibraryExW(L"nvcuvid.dll",nullptr,LOAD_LIBRARY_SEARCH_SYSTEM32);
        enc=LoadLibraryExW(L"nvEncodeAPI64.dll",nullptr,LOAD_LIBRARY_SEARCH_SYSTEM32);
        if(!cuda||!dec||!enc)return false;
        BIND(cuda,cuInit);BIND(cuda,cuDeviceGet);BIND(cuda,cuDeviceGetName);BIND(cuda,cuCtxCreate_v2);BIND(cuda,cuCtxDestroy_v2);
        BIND(cuda,cuMemAllocPitch_v2);BIND(cuda,cuMemFree_v2);BIND(cuda,cuMemcpy2DAsync_v2);
        BIND(cuda,cuStreamCreate);BIND(cuda,cuStreamDestroy_v2);
        BIND(cuda,cuEventCreate);BIND(cuda,cuEventRecord);BIND(cuda,cuEventSynchronize);BIND(cuda,cuEventDestroy_v2);
        BIND(cuda,cuModuleLoadData); BIND(cuda,cuModuleGetFunction); BIND(cuda,cuModuleUnload);
        BIND(cuda,cuMemAlloc_v2); BIND(cuda,cuMemcpyHtoD_v2); BIND(cuda,cuLaunchKernel); BIND(cuda,cuStreamSynchronize);
        BIND(dec,cuvidGetDecoderCaps);BIND(dec,cuvidCreateDecoder);BIND(dec,cuvidDestroyDecoder);
        BIND(dec,cuvidCreateVideoParser);BIND(dec,cuvidParseVideoData);BIND(dec,cuvidDestroyVideoParser);
        BIND(dec,cuvidDecodePicture);BIND(dec,cuvidMapVideoFrame64);BIND(dec,cuvidUnmapVideoFrame64);
        decltype(&::NvEncodeAPICreateInstance) NvEncodeAPICreateInstance=nullptr;BIND(enc,NvEncodeAPICreateInstance);
        CUdevice device;char name[128]={};CHECK(cuInit(0));CHECK(cuDeviceGet(&device,0));CHECK(cuDeviceGetName(name,sizeof(name),device));
        CHECK(cuCtxCreate_v2(&context,CU_CTX_SCHED_BLOCKING_SYNC,device));
        CHECK(cuStreamCreate(&stream,1));
        CUVIDDECODECAPS caps{};caps.eCodecType=cudaVideoCodec_H264;caps.eChromaFormat=cudaVideoChromaFormat_420;
        CHECK(cuvidGetDecoderCaps(&caps));if(!caps.bIsSupported)return false;
        api.version=NV_ENCODE_API_FUNCTION_LIST_VER;CHECK(NvEncodeAPICreateInstance(&api));
        NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS open{};open.version=NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;open.device=context;open.deviceType=NV_ENC_DEVICE_TYPE_CUDA;open.apiVersion=NVENCAPI_VERSION;
        CHECK(api.nvEncOpenEncodeSessionEx(&open,&encoder));
        fprintf(stderr,"%s: H264 NVDEC max %ux%u, NVENC session OK\n",name,caps.nMaxWidth,caps.nMaxHeight);
        CUVIDPARSERPARAMS p{};p.CodecType=cudaVideoCodec_H264;p.ulClockRate=1000;p.ulMaxNumDecodeSurfaces=20;p.ulMaxDisplayDelay=4;p.pUserData=this;
        p.pfnSequenceCallback=sequence;p.pfnDecodePicture=decode;p.pfnDisplayPicture=display;
        CHECK(cuvidCreateVideoParser(&parser,&p));return true;
    }
    bool completion(HANDLE& event){
        HANDLE e=CreateEventW(nullptr,FALSE,FALSE,nullptr);if(!e)return false;
        NV_ENC_EVENT_PARAMS par{};par.version=NV_ENC_EVENT_PARAMS_VER;par.completionEvent=e;
        if(api.nvEncRegisterAsyncEvent(encoder,&par)){CloseHandle(e);return false;}
        event=e;return true;
    }
    void release(HANDLE event){
        if(!event)return;
        NV_ENC_EVENT_PARAMS par{};par.version=NV_ENC_EVENT_PARAMS_VER;par.completionEvent=event;
        api.nvEncUnregisterAsyncEvent(encoder,&par);CloseHandle(event);
    }
    bool setup(const CUVIDEOFORMAT& f){
        if(f.codec!=cudaVideoCodec_H264 || f.chroma_format!=cudaVideoChromaFormat_420 || !f.progressive_sequence || f.bit_depth_luma_minus8 || f.bit_depth_chroma_minus8 || f.display_area.left || f.display_area.top || f.display_area.right!=(int)w || f.display_area.bottom!=(int)h || f.coded_width>4096 || f.coded_height>4096 || f.coded_width<w || f.coded_height<h || f.min_num_decode_surfaces>20) return false;
        if(decoder)return true;
        CUVIDDECODECREATEINFO d{};d.CodecType=f.codec;d.ChromaFormat=f.chroma_format;d.ulWidth=f.coded_width;d.ulHeight=f.coded_height;
        d.ulNumDecodeSurfaces=20;d.ulNumOutputSurfaces=4;d.OutputFormat=cudaVideoSurfaceFormat_NV12;d.DeinterlaceMode=cudaVideoDeinterlaceMode_Weave;
        d.display_area.right=(short)w;d.display_area.bottom=(short)h;d.ulTargetWidth=w;d.ulTargetHeight=h;
        CHECK(cuvidCreateDecoder(&decoder,&d));
        NV_ENC_INITIALIZE_PARAMS init{};init.version=NV_ENC_INITIALIZE_PARAMS_VER;init.encodeGUID=NV_ENC_CODEC_H264_GUID;init.presetGUID=NV_ENC_PRESET_P4_GUID;
        init.encodeWidth=init.darWidth=w;init.encodeHeight=init.darHeight=h;init.frameRateNum=fps;init.frameRateDen=1;init.enablePTD=1;init.tuningInfo=NV_ENC_TUNING_INFO_HIGH_QUALITY;
        if(async){
            NV_ENC_CAPS_PARAM query{};query.version=NV_ENC_CAPS_PARAM_VER;query.capsToQuery=NV_ENC_CAPS_ASYNC_ENCODE_SUPPORT;
            int supported=0;CHECK(api.nvEncGetEncodeCaps(encoder,init.encodeGUID,&query,&supported));
            async=supported!=0;
        }
        init.enableEncodeAsync=async;
        NV_ENC_PRESET_CONFIG preset{};preset.version=NV_ENC_PRESET_CONFIG_VER;preset.presetCfg.version=NV_ENC_CONFIG_VER;
        CHECK(api.nvEncGetEncodePresetConfigEx(encoder,init.encodeGUID,init.presetGUID,init.tuningInfo,&preset));
        auto& cfg=preset.presetCfg;init.encodeConfig=&cfg;cfg.gopLength=2*fps;cfg.frameIntervalP=1;cfg.rcParams.enableLookahead=0;cfg.rcParams.lookaheadDepth=0;cfg.rcParams.zeroReorderDelay=1;
        cfg.rcParams.rateControlMode=NV_ENC_PARAMS_RC_VBR;cfg.rcParams.averageBitRate=kbps*1000;cfg.rcParams.maxBitRate=kbps*2000;
        auto& avc=cfg.encodeCodecConfig.h264Config;avc.idrPeriod=cfg.gopLength;avc.repeatSPSPPS=1;
        auto& v=avc.h264VUIParameters;v.videoSignalTypePresentFlag=1;v.videoFormat=NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;v.videoFullRangeFlag=f.video_signal_description.video_full_range_flag;
        if(f.video_signal_description.matrix_coefficients==1){v.colourDescriptionPresentFlag=1;v.colourPrimaries=NV_ENC_VUI_COLOR_PRIMARIES_BT709;v.transferCharacteristics=NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;v.colourMatrix=NV_ENC_VUI_MATRIX_COEFFS_BT709;}
        CHECK(api.nvEncInitializeEncoder(encoder,&init));
        if(async && !completion(eos))return false;
        for(auto& slot:slots){
            CHECK(cuEventCreate(&slot.ready,2));
            if(async && !completion(slot.done))return false;
            CHECK(cuMemAllocPitch_v2(&slot.frame,&slot.pitch,w,h+h/2,16));
            NV_ENC_REGISTER_RESOURCE reg{};
            reg.version=NV_ENC_REGISTER_RESOURCE_VER;reg.resourceType=NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR;
            reg.resourceToRegister=(void*)slot.frame;reg.bufferFormat=NV_ENC_BUFFER_FORMAT_NV12;
            reg.width=w;reg.height=h;reg.pitch=(uint32_t)slot.pitch;
            CHECK(api.nvEncRegisterResource(encoder,&reg));slot.resource=reg.registeredResource;
            NV_ENC_CREATE_BITSTREAM_BUFFER bs{};bs.version=NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
            CHECK(api.nvEncCreateBitstreamBuffer(encoder,&bs));slot.bitstream=bs.bitstreamBuffer;
        }
        fprintf(stderr,"NVDEC %ux%u -> display %ux%u, NVENC P4 NV12 %u fps, queue %u async=%d\n",d.ulWidth,d.ulHeight,w,h,fps,DEPTH,async);
        return true;
    }
    // Consume in submission order; a slot stays registered and mapped until
    // the encoder has produced its packet. The last slots drain after EOS.
    bool drain(){
        Slot& slot=slots[read%DEPTH];
        if(!slot.busy)return false;
        if(async && WaitForSingleObject(slot.done,15000)!=WAIT_OBJECT_0)return false;
        slot.busy=false;
        NV_ENC_LOCK_BITSTREAM lock{};
        lock.version=NV_ENC_LOCK_BITSTREAM_VER;
        lock.outputBitstream=slot.bitstream;
        CHECK(api.nvEncLockBitstream(encoder,&lock));
        bool ok=lock.bitstreamBufferPtr && lock.bitstreamSizeInBytes && lock.outputTimeStamp==slot.ts
            && emit(user,(const unsigned char*)lock.bitstreamBufferPtr,lock.bitstreamSizeInBytes,(int64_t)lock.outputTimeStamp);
        CHECK(api.nvEncUnlockBitstream(encoder,slot.bitstream));
        CHECK(api.nvEncUnmapInputResource(encoder,slot.mapped));
        slot.mapped=nullptr;
        read++;
        return ok;
    }
    // Rust's display-order 30 Hz plan is applied BEFORE mapping NVDEC surfaces.
    // B pictures must still decode, but skipped pictures never touch the compositor.
    bool select(CUVIDPARSERDISPINFO& in){
        if(!decoder || !in.progressive_frame || in.picture_index<0 || in.picture_index>=20 || seen>=expected)return false;
        if(in.timestamp!=times[seen]){
            fprintf(stderr,"unexpected presentation time at picture %u: %lld vs %lld\n",seen,(long long)in.timestamp,(long long)times[seen]);return false;
        }
        unsigned n=repeats[seen++];
        for(unsigned k=0;k<n;k++){
            // Upsampling can select a single NVDEC surface twice. Release its
            // first mapping before mapping it again for the second output.
            if(k && submitted<idx && !submit())return false;
            if(!prepare(in))return false;
        }
        return true;
    }
    bool prepare(CUVIDPARSERDISPINFO& in){
        if(idx-read==DEPTH && !drain())return false;
        Slot& slot=slots[idx%DEPTH];
        if(paint){
            const unsigned char* pixels=nullptr;unsigned newBand=0;
            if(!paint(chat,idx,&pixels,&newBand))return false;
            if(pixels){
                if(!newBand || newBand>h || newBand%2)return false;
                // A single reusable atlas. Only wait on a subtitle change,
                // before overwriting pixels still in use by previous kernels.
                CHECK(cuStreamSynchronize(stream));band=newBand;
                CHECK(cuMemcpyHtoD_v2(atlas,pixels,(size_t)w*band*3));
                // The synchronous pageable HtoD API may return once the CPU
                // copy is staged. Finish the default stream before atlas use.
                CHECK(cuStreamSynchronize(nullptr));
            }
        }
        // NVDEC can enqueue postprocessing in the selected CUDA stream.
        // Order the 2-D copy after it, even with nonblocking streams.
        CUVIDPROCPARAMS pp{};pp.progressive_frame=1;pp.output_stream=stream;unsigned stride=0;
        CHECK(cuvidMapVideoFrame64(decoder,in.picture_index,&slot.input,&stride,&pp));
        mappedFrames++;
        CUDA_MEMCPY2D copy{};
        copy.srcMemoryType=copy.dstMemoryType=CU_MEMORYTYPE_DEVICE;
        copy.srcDevice=slot.input;copy.srcPitch=stride;
        copy.dstDevice=slot.frame;copy.dstPitch=slot.pitch;
        copy.WidthInBytes=w;copy.Height=h+h/2;
        CHECK(cuMemcpy2DAsync_v2(&copy,stream));
        if(band){
            unsigned top=h-band,pitch=(unsigned)slot.pitch;
            void* params[]={&slot.frame,&atlas,&pitch,&w,&h,&top,&band};
            CHECK(cuLaunchKernel(kernel,(w+127)/128,band+band/2,1,128,1,1,0,stream,params,nullptr));
        }
        CHECK(cuEventRecord(slot.ready,stream));
        slot.ts=idx++;
        // Keep one picture in CUDA preparation while NVENC consumes earlier
        // submissions. Never present a still-being-written surface to NVENC.
        if(!async || idx-submitted>=2)return submit();
        return true;
    }
    bool submit(){
        Slot& slot=slots[submitted%DEPTH];
        CHECK(cuEventSynchronize(slot.ready));
        CHECK(cuvidUnmapVideoFrame64(decoder,slot.input));slot.input=0;
        NV_ENC_MAP_INPUT_RESOURCE map{};
        map.version=NV_ENC_MAP_INPUT_RESOURCE_VER;map.registeredResource=slot.resource;
        CHECK(api.nvEncMapInputResource(encoder,&map));slot.mapped=map.mappedResource;
        NV_ENC_PIC_PARAMS pic{};
        pic.version=NV_ENC_PIC_PARAMS_VER;pic.inputBuffer=slot.mapped;
        pic.bufferFmt=map.mappedBufferFmt;pic.inputWidth=w;pic.inputHeight=h;pic.inputPitch=(uint32_t)slot.pitch;
        pic.pictureStruct=NV_ENC_PIC_STRUCT_FRAME;pic.outputBitstream=slot.bitstream;
        pic.frameIdx=submitted;pic.inputTimeStamp=slot.ts;pic.completionEvent=slot.done;
        if(step && submitted && submitted%step==0 && submitted/step<parts){
            pic.encodePicFlags=NV_ENC_PIC_FLAG_FORCEIDR|NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;cuts++;
        }
        auto result=api.nvEncEncodePicture(encoder,&pic);
        if(result!=NV_ENC_ERR_NEED_MORE_INPUT){CHECK(result);}
        slot.busy=true;submitted++;return true;
    }
    static int CUDAAPI sequence(void* ptr,CUVIDEOFORMAT* f){auto& d=*(Driver*)ptr; if(!d.failed && d.setup(*f))return 1; d.failed=true;return 0;}
    static int CUDAAPI decode(void* ptr,CUVIDPICPARAMS* f){
        auto& d=*(Driver*)ptr;
        if(d.failed || !d.decoder)return 0;
        auto status=d.cuvidDecodePicture(d.decoder,f);
        if(!status)return 1;
        fprintf(stderr,"decode error=%d idx=%d\n",status,f->CurrPicIdx);d.failed=true;return 0;
    }
    static int CUDAAPI display(void* ptr,CUVIDPARSERDISPINFO* f){
        auto& d=*(Driver*)ptr;
        if(!d.failed && f && d.select(*f))return 1;
        d.failed=true;return 0;
    }
};
extern "C" Driver* sc_open(unsigned w,unsigned h,unsigned fps,Sink sink){
    if(!w || !h || w>4096 || h>4096 || w%2 || h%2 || fps!=30 || !sink)return nullptr;
    auto* d=new(std::nothrow) Driver();if(!d)return nullptr;
    d->w=w;d->h=h;d->fps=fps;d->emit=sink;
    if(!d->open()){delete d;return nullptr;}return d;
}
extern "C" int sc_plan(Driver* d,const int64_t* times,const unsigned char* repeats,unsigned n,
                       unsigned step,unsigned parts,Paint paint,void* chat,int sync,unsigned kbps){
    if(!d || d->expected || !times || !repeats || !n || !parts || (paint && !chat))return 0;
    d->times=times;d->repeats=repeats;d->expected=n;d->step=step;d->parts=parts;
    if(kbps<500 || kbps>50000)return 0;d->kbps=kbps;
    d->paint=paint;d->chat=chat;d->async=!sync;
    if(!paint)return 1;
    const char* code=
#include "blend.inc"
    ;
    CHECK(d->cuModuleLoadData(&d->module,code));
    CHECK(d->cuModuleGetFunction(&d->kernel,d->module,"blend"));
    CHECK(d->cuMemAlloc_v2(&d->atlas,(size_t)d->w*d->h*3));
    return 1;
}
extern "C" int sc_push(Driver* d,const unsigned char* data,unsigned len,int64_t pts,void* out){
    if(!d || d->failed || !d->expected || !out)return 0;
    d->user=out;
    CUVIDSOURCEDATAPACKET p{};p.payload=data;p.payload_size=len;p.timestamp=pts;p.flags=len?(CUVID_PKT_TIMESTAMP|CUVID_PKT_ENDOFPICTURE):CUVID_PKT_ENDOFSTREAM;
    int parse=d->cuvidParseVideoData(d->parser,&p);
    if(parse || d->failed){fprintf(stderr,"parse=%d failed=%d encoded=%u\n",parse,d->failed,d->idx);return 0;}
    if(!len){
        if(!d->idx || d->seen!=d->expected)return 0;
        while(d->submitted<d->idx)if(!d->submit())return 0;
        NV_ENC_PIC_PARAMS pic{};pic.version=NV_ENC_PIC_PARAMS_VER;
        pic.encodePicFlags=NV_ENC_PIC_FLAG_EOS;pic.completionEvent=d->eos;
        if(d->api.nvEncEncodePicture(d->encoder,&pic))return 0;
        while(d->read<d->idx)if(!d->drain())return 0;
        if(d->async && WaitForSingleObject(d->eos,15000)!=WAIT_OBJECT_0)return 0;
        fprintf(stderr,"displayed=%u mapped=%u submitted=%u drained=%u idr_cuts=%u\n",d->seen,d->mappedFrames,d->submitted,d->read,d->cuts);
    }
    return 1;
}
extern "C" void sc_close(Driver* d){delete d;}
