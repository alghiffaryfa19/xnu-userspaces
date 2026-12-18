// ============================================================================
// OneiOS Hosted Kernel Transport (`AGXAccelerator` open type 0x4149, virtgpu)
// ============================================================================
#[cfg(target_os = "ios")]
pub mod iokit {
    use core::ptr::{read_volatile, write_volatile};
    use core::sync::atomic::{fence, Ordering};
    use std::collections::BTreeMap;

    use super::*;
    use crate::abi::{
        access_flags, as_bytes, device_flags, manifest_flags, map_perm, method, params_flags,
        NativeAdrenoAbiBoAlloc, NativeAdrenoAbiBoAllocReply, NativeAdrenoAbiBoCpuMap,
        NativeAdrenoAbiBoCpuMapReply, NativeAdrenoAbiBoFree, NativeAdrenoAbiBoImport,
        NativeAdrenoAbiBoMap, NativeAdrenoAbiBoMapReply, NativeAdrenoAbiDeviceInfo,
        NativeAdrenoAbiParams, NativeAdrenoAbiQueue, NativeAdrenoAbiQueueReply,
        NativeAdrenoAbiStatus, NativeAdrenoAbiSubmitAccess, NativeAdrenoAbiSubmitBuffer,
        NativeAdrenoAbiSubmitManifest, NativeAdrenoAbiSubmitManifestFlexHdr,
        NativeAdrenoAbiSubmitReply, NativeAdrenoAbiSurfaceGenReply, NativeAdrenoAbiTimestamp,
        NativeAdrenoAbiWaitFence, NATIVE_ADRENO_ABI_VERSION, NATIVE_ADRENO_TUNNEL_MAGIC,
    };

    pub type KernReturn = i32;
    pub type IoReturn = i32;
    pub type MachPort = u32;
    pub type IoService = MachPort;
    pub type IoConnect = MachPort;

    const KERN_SUCCESS: KernReturn = 0;

    // OneiOS DroidVMVirtgpuABI.h constants
    const DROIDVM_VIRTGPU_METHOD: u32 = 0x7200;
    const DROIDVM_VIRTGPU_OPEN_TYPE: u32 = 0x4149;

    const DROIDVM_VIRTGPU_GETPARAM: u32 = 0;
    const DROIDVM_VIRTGPU_GET_CAPS: u32 = 1;
    const DROIDVM_VIRTGPU_CONTEXT_INIT: u32 = 2;
    const DROIDVM_VIRTGPU_CREATE_BLOB: u32 = 3;
    const DROIDVM_VIRTGPU_MAP: u32 = 4;
    const DROIDVM_VIRTGPU_EXECBUFFER: u32 = 5;
    const DROIDVM_VIRTGPU_WAIT_FENCE: u32 = 6;
    const DROIDVM_VIRTGPU_GEM_CLOSE: u32 = 8;
    const DROIDVM_VIRTGPU_CREATE_BLOB_USER: u32 = 9;

    const DROIDVM_VIRTGPU_PARAM_CREATE_GUEST_HANDLE: u64 = 9;
    const DROIDVM_VIRTGPU_PARAM_ABI_VERSION: u64 = 0x100;

    const DROIDVM_VIRTGPU_BLOB_MEM_HOST3D: u32 = 2;
    const DROIDVM_VIRTGPU_BLOB_MEM_HOST3D_GUEST: u32 = 3;
    const DROIDVM_VIRTGPU_BLOB_FLAG_MAPPABLE: u32 = 1;
    const DROIDVM_VIRTGPU_BLOB_FLAG_CREATE_GUEST_HANDLE: u32 = 8;
    const DROIDVM_VIRTGPU_EXEC_FENCE: u32 = 1;

    const CAPSET_DRM: u32 = 6;
    const MAX_RINGS: u32 = 64;
    const SHMEM_BYTES: u64 = 16384;
    const FOREVER_NS: u64 = i64::MAX as u64;

    // MSM native context ccmd opcodes (matching xnuhost/src/gpu3d_msm.rs)
    const MSM_CCMD_IOCTL_SIMPLE: u32 = 2;
    const MSM_CCMD_GEM_NEW: u32 = 3;
    const MSM_CCMD_GEM_SET_IOVA: u32 = 4;
    const MSM_CCMD_GEM_SET_NAME: u32 = 6;
    const MSM_CCMD_GEM_SUBMIT: u32 = 7;

    const DRM_IOCTL_MSM_GET_PARAM: u32 = 0xc018_6440;
    const DRM_IOCTL_MSM_SUBMITQUEUE_NEW: u32 = 0xc00c_644a;
    const DRM_IOCTL_MSM_SUBMITQUEUE_CLOSE: u32 = 0x4004_644b;

    const MSM_PIPE_3D0: u32 = 1;
    const MSM_PARAM_GMEM_SIZE: u32 = 0x02;
    const MSM_PARAM_CHIP_ID: u32 = 0x03;
    const MSM_PARAM_GMEM_BASE: u32 = 0x06;
    const MSM_PARAM_FAULTS: u32 = 0x09;
    const MSM_PARAM_VA_START: u32 = 0x0e;
    const MSM_PARAM_VA_SIZE: u32 = 0x0f;
    const MSM_PARAM_HIGHEST_BANK_BIT: u32 = 0x10;
    const MSM_PARAM_UBWC_SWIZZLE: u32 = 0x12;
    const MSM_PARAM_MACROTILE_MODE: u32 = 0x13;

    const MSM_BO_GPU_READONLY: u32 = 0x0000_0002;
    const MSM_BO_CACHED_COHERENT: u32 = 0x0008_0000;
    const MSM_BO_GUEST_ALLOC: u32 = 0x8000_0000;

    const MSM_SUBMIT_BO_READ: u32 = 0x0001;
    const MSM_SUBMIT_BO_WRITE: u32 = 0x0002;
    const MSM_SUBMIT_BO_NO_IMPLICIT: u32 = 0x0004;
    const MSM_SUBMIT_NO_IMPLICIT: u32 = 0x8000_0000;
    const MSM_SUBMIT_SCOPED_SYNC: u32 = 0x4000_0000;
    const MSM_SUBMIT_CMD_BUF: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuGetparam {
        param: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuGetparamReply {
        value: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuGetCaps {
        capset_id: u32,
        version: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuContextInit {
        capset_id: u32,
        num_rings: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuContextInitReply {
        context_id: u32,
        pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuCreateBlob {
        blob_mem: u32,
        blob_flags: u32,
        size: u64,
        blob_id: u64,
        cmd_size: u32,
        pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuCreateBlobUser {
        address: u64,
        size: u64,
        blob_id: u64,
        blob_flags: u32,
        cmd_size: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuCreateBlobReply {
        handle: u32,
        resource_id: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuHandle {
        handle: u32,
        pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuMapReply {
        address: u64,
        size: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuExecbuffer {
        flags: u32,
        ring_idx: u32,
        size: u32,
        pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuExecbufferReply {
        fence: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct VirtgpuWaitFence {
        ring_idx: u32,
        pad: u32,
        fence: u64,
        timeout_ns: u64,
    }

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn mach_task_self() -> MachPort;
        fn IOServiceOpen(
            service: IoService,
            owning_task: MachPort,
            open_type: u32,
            connect: *mut IoConnect,
        ) -> KernReturn;
        fn IOServiceClose(connect: IoConnect) -> KernReturn;
        fn IOConnectCallStructMethod(
            connection: IoConnect,
            selector: u32,
            input_struct: *const u8,
            input_struct_cnt: usize,
            output_struct: *mut u8,
            output_struct_cnt: *mut usize,
        ) -> KernReturn;
    }

    unsafe extern "C" {
        fn clock_gettime_nsec_np(clock_id: i32) -> u64;
    }

    struct BoEntry {
        size: u64,
        user_address: u64,
        kernel_handle: u32,
        res_id: u32,
        iova: u64,
        cpu_ptr: *mut u8,
        cpu_size: usize,
    }

    pub struct IoKitAdrenoTransport {
        connect: IoConnect,
        selector: u32,
        shmem_handle: u32,
        shmem_ptr: *mut u8,
        rsp_mem_offset: usize,
        seqno: u32,
        next_blob_id: u64,
        next_bo_handle: u64,
        next_guest_fence: u32,
        default_queue: u32,
        dev_info: NativeAdrenoAbiDeviceInfo,
        bos: BTreeMap<u64, BoEntry>,
    }

    // SAFETY: Exclusively owned behind `&mut self` (and `Mutex` in `NmV2Device`).
    unsafe impl Send for IoKitAdrenoTransport {}

    fn vg_call_raw(
        connect: IoConnect,
        selector: u32,
        op: u32,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, IoReturn> {
        let mut stack_buf = [0u8; 512];
        let total = 8 + input.len();
        let mut heap_buf = Vec::new();
        let buf: &mut [u8] = if total <= stack_buf.len() {
            &mut stack_buf[..total]
        } else {
            heap_buf.resize(total, 0);
            &mut heap_buf[..]
        };
        buf[0..4].copy_from_slice(&NATIVE_ADRENO_TUNNEL_MAGIC.to_le_bytes());
        buf[4..8].copy_from_slice(&(DROIDVM_VIRTGPU_METHOD + op).to_le_bytes());
        if !input.is_empty() {
            buf[8..total].copy_from_slice(input);
        }
        let mut out_len = output.len();
        let kr = unsafe {
            IOConnectCallStructMethod(
                connect,
                selector,
                buf.as_ptr(),
                total,
                if output.is_empty() {
                    core::ptr::null_mut()
                } else {
                    output.as_mut_ptr()
                },
                if output.is_empty() {
                    core::ptr::null_mut()
                } else {
                    &mut out_len
                },
            )
        };
        if kr != KERN_SUCCESS {
            return Err(kr);
        }
        Ok(out_len)
    }

    /// Lock-free `WAIT_FENCE` over OneiOS `DROIDVM_VIRTGPU_WAIT_FENCE` (ring 0).
    pub fn call_tunnel_raw(
        _connect: IoConnect,
        _selector: u32,
        abi_method: u32,
        _input: &[u8],
        _output: &mut [u8],
    ) -> Result<usize, XnuAdrenoError> {
        Err(XnuAdrenoError::UnsupportedMethod(abi_method))
    }

    pub fn map_cpu_view_raw(
        _connect: IoConnect,
        _token: u32,
    ) -> Result<(*mut u8, usize), XnuAdrenoError> {
        Err(XnuAdrenoError::UnsupportedMethod(method::BO_CPU_MAP))
    }

    pub fn unmap_cpu_view_raw(
        _connect: IoConnect,
        _token: u32,
        _addr: *mut u8,
    ) -> Result<(), XnuAdrenoError> {
        Err(XnuAdrenoError::UnsupportedMethod(method::BO_CPU_UNMAP))
    }

    pub fn wait_fence_tunnel_raw(
        connect: IoConnect,
        selector: u32,
        fence_value: u64,
        timeout_ns: u64,
    ) -> Result<(), XnuAdrenoError> {
        if fence_value == 0 {
            return Ok(());
        }
        let clamped_timeout = if timeout_ns == 0 || timeout_ns > FOREVER_NS {
            FOREVER_NS
        } else {
            timeout_ns
        };
        let req = VirtgpuWaitFence {
            ring_idx: 0,
            pad: 0,
            fence: fence_value,
            timeout_ns: clamped_timeout,
        };
        let req_bytes = unsafe {
            core::slice::from_raw_parts(
                (&req as *const VirtgpuWaitFence).cast::<u8>(),
                size_of::<VirtgpuWaitFence>(),
            )
        };
        vg_call_raw(connect, selector, DROIDVM_VIRTGPU_WAIT_FENCE, req_bytes, &mut []).map_err(
            |status| XnuAdrenoError::IoKitError {
                method: method::WAIT_FENCE,
                status,
            },
        )?;
        Ok(())
    }

    fn pod_bytes<T>(v: &T) -> &[u8] {
        unsafe { core::slice::from_raw_parts((v as *const T).cast::<u8>(), size_of::<T>()) }
    }

    fn pod_bytes_mut<T>(v: &mut T) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut((v as *mut T).cast::<u8>(), size_of::<T>()) }
    }

    impl IoKitAdrenoTransport {
        fn vg_call(
            &self,
            op: u32,
            input: &[u8],
            output: &mut [u8],
            abi_method: u32,
        ) -> Result<usize, XnuAdrenoError> {
            vg_call_raw(self.connect, self.selector, op, input, output).map_err(|status| {
                XnuAdrenoError::IoKitError {
                    method: abi_method,
                    status,
                }
            })
        }

        fn next_seqno(&mut self) -> u32 {
            self.seqno = self.seqno.wrapping_add(1);
            self.seqno
        }

        fn exec_ccmd(&mut self, ccmd: &[u8], fenced: bool, abi_method: u32) -> Result<u64, XnuAdrenoError> {
            let hdr = VirtgpuExecbuffer {
                flags: if fenced { DROIDVM_VIRTGPU_EXEC_FENCE } else { 0 },
                ring_idx: 0,
                size: ccmd.len() as u32,
                pad: 0,
            };
            let mut wire = Vec::with_capacity(size_of::<VirtgpuExecbuffer>() + ccmd.len());
            wire.extend_from_slice(pod_bytes(&hdr));
            wire.extend_from_slice(ccmd);
            let mut rep = VirtgpuExecbufferReply::default();
            self.vg_call(
                DROIDVM_VIRTGPU_EXECBUFFER,
                &wire,
                pod_bytes_mut(&mut rep),
                abi_method,
            )?;
            Ok(rep.fence)
        }

        fn ioctl_simple(
            &mut self,
            ioctl_nr: u32,
            payload: &mut [u8],
            abi_method: u32,
        ) -> Result<i32, XnuAdrenoError> {
            let seq = self.next_seqno();
            let ccmd_len = 20 + payload.len();
            let mut ccmd = Vec::with_capacity(ccmd_len);
            ccmd.extend_from_slice(&MSM_CCMD_IOCTL_SIMPLE.to_le_bytes());
            ccmd.extend_from_slice(&(ccmd_len as u32).to_le_bytes());
            ccmd.extend_from_slice(&seq.to_le_bytes());
            ccmd.extend_from_slice(&0u32.to_le_bytes()); // rsp_off = 0
            ccmd.extend_from_slice(&ioctl_nr.to_le_bytes());
            ccmd.extend_from_slice(payload);

            let has_out = (ioctl_nr & 0x8000_0000) != 0;
            let expected_rsp = 8 + if has_out { payload.len() } else { 0 };
            if !self.shmem_ptr.is_null() {
                unsafe {
                    let rsp_ptr = self.shmem_ptr.add(self.rsp_mem_offset);
                    write_volatile(rsp_ptr.cast::<u32>(), expected_rsp as u32);
                    fence(Ordering::SeqCst);
                }
            }

            let f = self.exec_ccmd(&ccmd, true, abi_method)?;
            wait_fence_tunnel_raw(self.connect, self.selector, f, FOREVER_NS)?;

            if self.shmem_ptr.is_null() {
                return Ok(0);
            }
            unsafe {
                fence(Ordering::SeqCst);
                let rsp_ptr = self.shmem_ptr.add(self.rsp_mem_offset);
                let ret = read_volatile(rsp_ptr.add(4).cast::<i32>());
                if has_out && ret == 0 {
                    core::ptr::copy_nonoverlapping(rsp_ptr.add(8), payload.as_mut_ptr(), payload.len());
                }
                Ok(ret)
            }
        }

        fn msm_get_param(&mut self, param: u32) -> Option<u64> {
            let mut payload = [0u8; 24];
            payload[0..4].copy_from_slice(&MSM_PIPE_3D0.to_le_bytes());
            payload[4..8].copy_from_slice(&param.to_le_bytes());
            match self.ioctl_simple(DRM_IOCTL_MSM_GET_PARAM, &mut payload, method::GET_DEVICE_INFO) {
                Ok(0) => Some(u64::from_le_bytes(payload[8..16].try_into().ok()?)),
                _ => None,
            }
        }

        fn msm_set_iova(&mut self, res_id: u32, iova: u64, abi_method: u32) -> Result<(), XnuAdrenoError> {
            let seq = self.next_seqno();
            let mut ccmd = [0u8; 32];
            ccmd[0..4].copy_from_slice(&MSM_CCMD_GEM_SET_IOVA.to_le_bytes());
            ccmd[4..8].copy_from_slice(&32u32.to_le_bytes());
            ccmd[8..12].copy_from_slice(&seq.to_le_bytes());
            ccmd[12..16].copy_from_slice(&0u32.to_le_bytes());
            ccmd[16..24].copy_from_slice(&iova.to_le_bytes());
            ccmd[24..28].copy_from_slice(&res_id.to_le_bytes());
            let _ = self.exec_ccmd(&ccmd, false, abi_method)?;
            Ok(())
        }

        fn msm_set_bo_name(&mut self, res_id: u32, tag: &[u8; 4]) {
            if res_id == 0 {
                return;
            }
            let seq = self.next_seqno();
            let mut ccmd = [0u8; 28];
            ccmd[0..4].copy_from_slice(&MSM_CCMD_GEM_SET_NAME.to_le_bytes());
            ccmd[4..8].copy_from_slice(&28u32.to_le_bytes());
            ccmd[8..12].copy_from_slice(&seq.to_le_bytes());
            ccmd[12..16].copy_from_slice(&0u32.to_le_bytes());
            ccmd[16..20].copy_from_slice(&res_id.to_le_bytes());
            ccmd[20..24].copy_from_slice(&4u32.to_le_bytes());
            ccmd[24..28].copy_from_slice(tag);
            let _ = self.exec_ccmd(&ccmd, false, method::BO_CPU_MAP);
        }

        fn create_blob_for_bo(
            &mut self,
            size: u64,
            user_address: u64,
            iova: u64,
            permissions: u32,
            mappable: bool,
            abi_method: u32,
        ) -> Result<(u32, u32), XnuAdrenoError> {
            let blob_id = self.next_blob_id;
            self.next_blob_id = self.next_blob_id.wrapping_add(1);
            let seq = self.next_seqno();
            let readonly_flag = if permissions != 0 && (permissions & map_perm::WRITE) == 0 {
                MSM_BO_GPU_READONLY
            } else {
                0
            };
            let gem_flags = MSM_BO_GUEST_ALLOC | MSM_BO_CACHED_COHERENT | readonly_flag;

            // MSM_CCMD_GEM_NEW (40 bytes)
            let mut ccmd = [0u8; 40];
            ccmd[0..4].copy_from_slice(&MSM_CCMD_GEM_NEW.to_le_bytes());
            ccmd[4..8].copy_from_slice(&40u32.to_le_bytes());
            ccmd[8..12].copy_from_slice(&seq.to_le_bytes());
            ccmd[12..16].copy_from_slice(&0u32.to_le_bytes());
            ccmd[16..24].copy_from_slice(&iova.to_le_bytes());
            ccmd[24..32].copy_from_slice(&size.to_le_bytes());
            ccmd[32..36].copy_from_slice(&gem_flags.to_le_bytes());
            ccmd[36..40].copy_from_slice(&(blob_id as u32).to_le_bytes());

            let blob_flags = (if mappable || user_address != 0 {
                DROIDVM_VIRTGPU_BLOB_FLAG_MAPPABLE
            } else {
                0
            }) | DROIDVM_VIRTGPU_BLOB_FLAG_CREATE_GUEST_HANDLE;

            let mut reply = VirtgpuCreateBlobReply::default();
            if user_address != 0 {
                let req = VirtgpuCreateBlobUser {
                    address: user_address,
                    size,
                    blob_id,
                    blob_flags,
                    cmd_size: ccmd.len() as u32,
                };
                let mut wire = Vec::with_capacity(size_of::<VirtgpuCreateBlobUser>() + ccmd.len());
                wire.extend_from_slice(pod_bytes(&req));
                wire.extend_from_slice(&ccmd);
                self.vg_call(
                    DROIDVM_VIRTGPU_CREATE_BLOB_USER,
                    &wire,
                    pod_bytes_mut(&mut reply),
                    abi_method,
                )?;
            } else {
                let req = VirtgpuCreateBlob {
                    blob_mem: DROIDVM_VIRTGPU_BLOB_MEM_HOST3D_GUEST,
                    blob_flags,
                    size,
                    blob_id,
                    cmd_size: ccmd.len() as u32,
                    pad: 0,
                };
                let mut wire = Vec::with_capacity(size_of::<VirtgpuCreateBlob>() + ccmd.len());
                wire.extend_from_slice(pod_bytes(&req));
                wire.extend_from_slice(&ccmd);
                self.vg_call(
                    DROIDVM_VIRTGPU_CREATE_BLOB,
                    &wire,
                    pod_bytes_mut(&mut reply),
                    abi_method,
                )?;
            }
            if reply.handle == 0 || reply.resource_id == 0 {
                return Err(XnuAdrenoError::IoKitError {
                    method: abi_method,
                    status: -1,
                });
            }
            Ok((reply.handle, reply.resource_id))
        }

        pub fn open(accelerator_service: IoService) -> Result<Self, XnuAdrenoError> {
            if accelerator_service == 0 {
                return Err(XnuAdrenoError::InvalidArgument("null accelerator io_service_t"));
            }
            let mut connect: IoConnect = 0;
            let kr = unsafe {
                IOServiceOpen(
                    accelerator_service,
                    mach_task_self(),
                    DROIDVM_VIRTGPU_OPEN_TYPE,
                    &mut connect,
                )
            };
            if kr != KERN_SUCCESS || connect == 0 {
                return Err(XnuAdrenoError::IoKitError { method: 0, status: kr });
            }

            let mut probe_hdr = [0u8; 8];
            probe_hdr[0..4].copy_from_slice(&NATIVE_ADRENO_TUNNEL_MAGIC.to_le_bytes());
            probe_hdr[4..8].copy_from_slice(&NATIVE_ADRENO_PROBE_METHOD.to_le_bytes());

            let mut last_kr: IoReturn = -1;
            let selector = match discover_tunnel_selector(|s| {
                let st = unsafe {
                    IOConnectCallStructMethod(
                        connect,
                        s,
                        probe_hdr.as_ptr(),
                        probe_hdr.len(),
                        core::ptr::null_mut(),
                        core::ptr::null_mut(),
                    )
                };
                last_kr = st;
                st
            }) {
                Some(s) => s,
                None => {
                    unsafe {
                        let _ = IOServiceClose(connect);
                    }
                    return Err(XnuAdrenoError::IoKitError {
                        method: NATIVE_ADRENO_PROBE_METHOD,
                        status: last_kr,
                    });
                }
            };

            let mut t = Self {
                connect,
                selector,
                shmem_handle: 0,
                shmem_ptr: core::ptr::null_mut(),
                rsp_mem_offset: 64,
                seqno: 0,
                next_blob_id: 1,
                next_bo_handle: 1,
                next_guest_fence: 1,
                default_queue: 1,
                dev_info: NativeAdrenoAbiDeviceInfo {
                    chip_id: ADRENO740_CHIP_ID,
                    gmem_bytes: ADRENO740_GMEM_BYTES,
                    gmem_base: ADRENO740_GMEM_BASE,
                    uche_trap_base: ADRENO740_UCHE_TRAP_BASE,
                    va_start: ADRENO740_VA_START,
                    va_size: ADRENO740_VA_SIZE,
                    highest_bank_bit: ADRENO740_HIGHEST_BANK_BIT,
                    ubwc_swizzle: ADRENO740_UBWC_SWIZZLE,
                    macrotile_mode: ADRENO740_MACROTILE_MODE,
                    ubwc_version: ADRENO740_UBWC_VERSION,
                    flags: device_flags::CLIENT_IOVA | device_flags::CACHED_COHERENT,
                    reserved: 0,
                },
                bos: BTreeMap::new(),
            };

            // Verify ABI + guest handle support
            let mut gp_rep = VirtgpuGetparamReply::default();
            let gp_abi = VirtgpuGetparam {
                param: DROIDVM_VIRTGPU_PARAM_ABI_VERSION,
            };
            t.vg_call(DROIDVM_VIRTGPU_GETPARAM, pod_bytes(&gp_abi), pod_bytes_mut(&mut gp_rep), 0)?;
            let gp_gh = VirtgpuGetparam {
                param: DROIDVM_VIRTGPU_PARAM_CREATE_GUEST_HANDLE,
            };
            t.vg_call(DROIDVM_VIRTGPU_GETPARAM, pod_bytes(&gp_gh), pod_bytes_mut(&mut gp_rep), 0)?;

            // GET_CAPS (DRM capset 6)
            let caps_req = VirtgpuGetCaps {
                capset_id: CAPSET_DRM,
                version: 0,
            };
            let mut caps_buf = [0u8; 256];
            t.vg_call(DROIDVM_VIRTGPU_GET_CAPS, pod_bytes(&caps_req), &mut caps_buf, 0)?;

            // CONTEXT_INIT (DRM capset 6, 64 rings)
            let ctx_req = VirtgpuContextInit {
                capset_id: CAPSET_DRM,
                num_rings: MAX_RINGS,
            };
            let mut ctx_rep = VirtgpuContextInitReply::default();
            t.vg_call(
                DROIDVM_VIRTGPU_CONTEXT_INIT,
                pod_bytes(&ctx_req),
                pod_bytes_mut(&mut ctx_rep),
                0,
            )?;

            // Create & map HOST3D shmem (blob_id = 0)
            let shmem_req = VirtgpuCreateBlob {
                blob_mem: DROIDVM_VIRTGPU_BLOB_MEM_HOST3D,
                blob_flags: DROIDVM_VIRTGPU_BLOB_FLAG_MAPPABLE,
                size: SHMEM_BYTES,
                blob_id: 0,
                cmd_size: 0,
                pad: 0,
            };
            let mut shmem_rep = VirtgpuCreateBlobReply::default();
            t.vg_call(
                DROIDVM_VIRTGPU_CREATE_BLOB,
                pod_bytes(&shmem_req),
                pod_bytes_mut(&mut shmem_rep),
                0,
            )?;
            t.shmem_handle = shmem_rep.handle;

            let map_in = VirtgpuHandle {
                handle: t.shmem_handle,
                pad: 0,
            };
            let mut map_rep = VirtgpuMapReply::default();
            t.vg_call(
                DROIDVM_VIRTGPU_MAP,
                pod_bytes(&map_in),
                pod_bytes_mut(&mut map_rep),
                0,
            )?;
            if map_rep.address == 0 || map_rep.size < SHMEM_BYTES {
                return Err(XnuAdrenoError::IoKitError { method: 0, status: -1 });
            }
            t.shmem_ptr = map_rep.address as *mut u8;
            let rsp_off = unsafe { read_volatile(t.shmem_ptr.add(4).cast::<u32>()) } as usize;
            if rsp_off > 0 && rsp_off < SHMEM_BYTES as usize {
                t.rsp_mem_offset = rsp_off;
            }

            // Query live MSM hardware parameters from host drm/msm
            if let Some(v) = t.msm_get_param(MSM_PARAM_CHIP_ID) {
                if v != 0 {
                    t.dev_info.chip_id = v as u32;
                }
            }
            if let Some(v) = t.msm_get_param(MSM_PARAM_GMEM_SIZE) {
                if v != 0 {
                    t.dev_info.gmem_bytes = v as u32;
                }
            }
            if let Some(v) = t.msm_get_param(MSM_PARAM_GMEM_BASE) {
                if v != 0 {
                    t.dev_info.gmem_base = v;
                }
            }
            if let Some(v) = t.msm_get_param(MSM_PARAM_HIGHEST_BANK_BIT) {
                if v != 0 {
                    t.dev_info.highest_bank_bit = v as u32;
                }
            }
            if let Some(v) = t.msm_get_param(MSM_PARAM_UBWC_SWIZZLE) {
                t.dev_info.ubwc_swizzle = v as u32;
            }
            if let Some(v) = t.msm_get_param(MSM_PARAM_MACROTILE_MODE) {
                t.dev_info.macrotile_mode = v as u32;
            }
            if let Some(v) = t.msm_get_param(MSM_PARAM_VA_START) {
                if v != 0 {
                    t.dev_info.va_start = v;
                }
            }
            if let Some(v) = t.msm_get_param(MSM_PARAM_VA_SIZE) {
                if v != 0 {
                    t.dev_info.va_size = v;
                }
            }

            Ok(t)
        }

        pub const fn raw_connect(&self) -> IoConnect {
            self.connect
        }

        pub const fn wait_fence_handle(&self) -> Option<(IoConnect, u32)> {
            // Return None so UniXNU/NativeMetal >= 677cdbb routes all BO alloc/free/map/submit/wait
            // calls through IoKitAdrenoTransport (0x4149 DROIDVM_VIRTGPU) instead of raw 'NTNL' tunnels.
            None
        }

        pub const fn is_mailbox(&self) -> bool {
            false
        }

        fn submit_ibs_and_accesses(
            &mut self,
            queue: u32,
            ibs: &[NativeAdrenoAbiSubmitBuffer],
            accesses: &[(u64, u32)],
            manifest_complete: bool,
            abi_method: u32,
        ) -> Result<u64, XnuAdrenoError> {
            let qid = if queue != 0 { queue } else { self.default_queue };
            // (res_id, iova, bflags)
            let mut submit_bos: Vec<(u32, u64, u32)> = Vec::with_capacity(ibs.len() + accesses.len());
            let mut cmds: Vec<(u32, u32, u32)> = Vec::with_capacity(ibs.len());
            for sb in ibs {
                if sb.bytes == 0 {
                    continue;
                }
                let bo = self
                    .bos
                    .get(&sb.handle)
                    .ok_or(XnuAdrenoError::InvalidArgument("SUBMIT unknown IB handle"))?;
                if bo.res_id == 0 || sb.iova < bo.iova {
                    return Err(XnuAdrenoError::InvalidArgument("SUBMIT unmapped IB handle"));
                }
                let submit_idx = match submit_bos.iter().position(|&(r, _, _)| r == bo.res_id) {
                    Some(idx) => idx as u32,
                    None => {
                        let idx = submit_bos.len() as u32;
                        submit_bos.push((bo.res_id, bo.iova, MSM_SUBMIT_BO_READ | MSM_SUBMIT_BO_NO_IMPLICIT));
                        idx
                    }
                };
                let submit_offset = (sb.iova - bo.iova) as u32;
                cmds.push((submit_idx, submit_offset, sb.bytes as u32));
            }

            let mut scoped = manifest_complete;
            if scoped {
                for &(handle, pages_and_flags) in accesses {
                    if let Some(bo) = self.bos.get(&handle) {
                        if bo.res_id == 0 || bo.iova == 0 {
                            scoped = false;
                            break;
                        }
                        let mut bflags = MSM_SUBMIT_BO_READ | MSM_SUBMIT_BO_NO_IMPLICIT;
                        if (pages_and_flags & access_flags::WRITE) != 0 {
                            bflags |= MSM_SUBMIT_BO_WRITE;
                        }
                        if let Some(existing) = submit_bos.iter_mut().find(|x| x.0 == bo.res_id) {
                            existing.2 |= bflags;
                        } else {
                            submit_bos.push((bo.res_id, bo.iova, bflags));
                        }
                    } else {
                        scoped = false;
                        break;
                    }
                }
            }

            let seq = self.next_seqno();
            let guest_fence = self.next_guest_fence;
            self.next_guest_fence = self.next_guest_fence.wrapping_add(1).max(1);
            let submit_flags = MSM_SUBMIT_NO_IMPLICIT | if scoped { MSM_SUBMIT_SCOPED_SYNC } else { 0 };
            let ccmd_len = 36 + submit_bos.len() * 16 + cmds.len() * 32;
            let mut ccmd = Vec::with_capacity(ccmd_len);
            ccmd.extend_from_slice(&MSM_CCMD_GEM_SUBMIT.to_le_bytes());
            ccmd.extend_from_slice(&(ccmd_len as u32).to_le_bytes());
            ccmd.extend_from_slice(&seq.to_le_bytes());
            ccmd.extend_from_slice(&0u32.to_le_bytes()); // rsp_off
            ccmd.extend_from_slice(&submit_flags.to_le_bytes()); // flags
            ccmd.extend_from_slice(&qid.to_le_bytes()); // queue_id
            ccmd.extend_from_slice(&(submit_bos.len() as u32).to_le_bytes()); // nr_bos
            ccmd.extend_from_slice(&(cmds.len() as u32).to_le_bytes()); // nr_cmds
            ccmd.extend_from_slice(&guest_fence.to_le_bytes()); // fence
            for &(res_id, iova, bflags) in &submit_bos {
                ccmd.extend_from_slice(&bflags.to_le_bytes());
                ccmd.extend_from_slice(&res_id.to_le_bytes());
                ccmd.extend_from_slice(&iova.to_le_bytes());
            }
            for &(sidx, soff, ssize) in &cmds {
                ccmd.extend_from_slice(&MSM_SUBMIT_CMD_BUF.to_le_bytes());
                ccmd.extend_from_slice(&sidx.to_le_bytes());
                ccmd.extend_from_slice(&soff.to_le_bytes());
                ccmd.extend_from_slice(&ssize.to_le_bytes());
                ccmd.extend_from_slice(&0u32.to_le_bytes());
                ccmd.extend_from_slice(&0u32.to_le_bytes());
                ccmd.extend_from_slice(&0u64.to_le_bytes());
            }

            let host_fence = self.exec_ccmd(&ccmd, true, abi_method)?;
            // Diagnostic isolation: wait synchronously for GPU + host ShadowBo download to finish
            // before returning so guest CPU cannot overwrite ring/uniform BOs for Frame N+1 mid-dl.
            let _ = wait_fence_tunnel_raw(self.connect, self.selector, host_fence, FOREVER_NS);
            Ok(host_fence)
        }
    }

    impl Drop for IoKitAdrenoTransport {
        fn drop(&mut self) {
            for bo in self.bos.values() {
                if bo.kernel_handle != 0 {
                    let close = VirtgpuHandle {
                        handle: bo.kernel_handle,
                        pad: 0,
                    };
                    let _ = vg_call_raw(
                        self.connect,
                        self.selector,
                        DROIDVM_VIRTGPU_GEM_CLOSE,
                        pod_bytes(&close),
                        &mut [],
                    );
                }
            }
            if self.shmem_handle != 0 {
                let close = VirtgpuHandle {
                    handle: self.shmem_handle,
                    pad: 0,
                };
                let _ = vg_call_raw(
                    self.connect,
                    self.selector,
                    DROIDVM_VIRTGPU_GEM_CLOSE,
                    pod_bytes(&close),
                    &mut [],
                );
            }
            if self.connect != 0 {
                unsafe {
                    let _ = IOServiceClose(self.connect);
                }
            }
        }
    }

    impl XnuAdrenoTransport for IoKitAdrenoTransport {
        fn call_tunnel(
            &mut self,
            abi_method: u32,
            input: &[u8],
            output: &mut [u8],
        ) -> Result<usize, XnuAdrenoError> {
            match abi_method {
                method::QUERY => {
                    let rep = NativeAdrenoAbiParams {
                        abi_version: NATIVE_ADRENO_ABI_VERSION,
                        input_bits: 48,
                        output_bits: 48,
                        flags: params_flags::HOST_IMPORT | params_flags::OWNED_COHERENT,
                        max_bo_bytes: 512 * 1024 * 1024,
                    };
                    let b = as_bytes(&rep);
                    if output.len() < b.len() {
                        return Err(XnuAdrenoError::InvalidArgument("QUERY output too small"));
                    }
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::GET_DEVICE_INFO => {
                    let b = as_bytes(&self.dev_info);
                    if output.len() < b.len() {
                        return Err(XnuAdrenoError::InvalidArgument("GET_DEVICE_INFO output too small"));
                    }
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::CREATE_QUEUE => {
                    let mut payload = [0u8; 12];
                    payload[0..4].copy_from_slice(&0u32.to_le_bytes()); // flags
                    payload[4..8].copy_from_slice(&1u32.to_le_bytes()); // prio
                    payload[8..12].copy_from_slice(&0u32.to_le_bytes()); // id out
                    let ret = self.ioctl_simple(DRM_IOCTL_MSM_SUBMITQUEUE_NEW, &mut payload, abi_method)?;
                    let qid = if ret == 0 {
                        u32::from_le_bytes(payload[8..12].try_into().unwrap())
                    } else {
                        self.default_queue
                    };
                    if qid != 0 {
                        self.default_queue = qid;
                    }
                    let rep = NativeAdrenoAbiQueueReply { queue: qid as u64 };
                    let b = as_bytes(&rep);
                    if output.len() < b.len() {
                        return Err(XnuAdrenoError::InvalidArgument("CREATE_QUEUE output too small"));
                    }
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::CLOSE_QUEUE => {
                    if input.len() >= size_of::<NativeAdrenoAbiQueue>() {
                        let q = unsafe { core::ptr::read_unaligned(input.as_ptr().cast::<NativeAdrenoAbiQueue>()) };
                        let mut payload = (q.queue as u32).to_le_bytes();
                        let _ = self.ioctl_simple(DRM_IOCTL_MSM_SUBMITQUEUE_CLOSE, &mut payload, abi_method);
                    }
                    Ok(0)
                }
                method::BO_ALLOC => {
                    if input.len() < size_of::<NativeAdrenoAbiBoAlloc>() {
                        return Err(XnuAdrenoError::InvalidArgument("BO_ALLOC input too small"));
                    }
                    let req = unsafe { core::ptr::read_unaligned(input.as_ptr().cast::<NativeAdrenoAbiBoAlloc>()) };
                    let size = (req.bytes.max(4096) + 4095) & !4095;
                    let handle = self.next_bo_handle;
                    self.next_bo_handle += 1;
                    self.bos.insert(
                        handle,
                        BoEntry {
                            size,
                            user_address: 0,
                            kernel_handle: 0,
                            res_id: 0,
                            iova: 0,
                            cpu_ptr: core::ptr::null_mut(),
                            cpu_size: 0,
                        },
                    );
                    let rep = NativeAdrenoAbiBoAllocReply { handle };
                    let b = as_bytes(&rep);
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::BO_IMPORT => {
                    if input.len() < size_of::<NativeAdrenoAbiBoImport>() {
                        return Err(XnuAdrenoError::InvalidArgument("BO_IMPORT input too small"));
                    }
                    let req = unsafe { core::ptr::read_unaligned(input.as_ptr().cast::<NativeAdrenoAbiBoImport>()) };
                    if req.address == 0 || req.bytes == 0 || (req.address & 4095) != 0 {
                        return Err(XnuAdrenoError::InvalidArgument("BO_IMPORT unaligned or empty"));
                    }
                    let size = (req.bytes + 4095) & !4095;
                    let handle = self.next_bo_handle;
                    self.next_bo_handle += 1;
                    self.bos.insert(
                        handle,
                        BoEntry {
                            size,
                            user_address: req.address,
                            kernel_handle: 0,
                            res_id: 0,
                            iova: 0,
                            cpu_ptr: req.address as *mut u8,
                            cpu_size: size as usize,
                        },
                    );
                    let rep = NativeAdrenoAbiBoAllocReply { handle };
                    let b = as_bytes(&rep);
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::BO_MAP => {
                    if input.len() < size_of::<NativeAdrenoAbiBoMap>() {
                        return Err(XnuAdrenoError::InvalidArgument("BO_MAP input too small"));
                    }
                    let req = unsafe { core::ptr::read_unaligned(input.as_ptr().cast::<NativeAdrenoAbiBoMap>()) };
                    let (size, user_address, existing_kh, existing_res, existing_iova) = {
                        let bo = self
                            .bos
                            .get(&req.handle)
                            .ok_or(XnuAdrenoError::InvalidArgument("BO_MAP unknown handle"))?;
                        (bo.size, bo.user_address, bo.kernel_handle, bo.res_id, bo.iova)
                    };
                    if existing_kh == 0 {
                        let (kh, res_id) = self.create_blob_for_bo(
                            size,
                            user_address,
                            req.iova,
                            req.permissions,
                            false,
                            abi_method,
                        )?;
                        if let Some(bo) = self.bos.get_mut(&req.handle) {
                            bo.kernel_handle = kh;
                            bo.res_id = res_id;
                            bo.iova = req.iova;
                        }
                    } else {
                        if existing_iova != req.iova {
                            self.msm_set_iova(existing_res, req.iova, abi_method)?;
                            if let Some(bo) = self.bos.get_mut(&req.handle) {
                                bo.iova = req.iova;
                            }
                        }
                        if req.permissions != 0 && (req.permissions & map_perm::WRITE) == 0 {
                            self.msm_set_bo_name(existing_res, b"ro\0\0");
                        }
                    }
                    let rep = NativeAdrenoAbiBoMapReply { iova: req.iova };
                    let b = as_bytes(&rep);
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::BO_CPU_MAP => {
                    if input.len() < size_of::<NativeAdrenoAbiBoCpuMap>() {
                        return Err(XnuAdrenoError::InvalidArgument("BO_CPU_MAP input too small"));
                    }
                    let req = unsafe { core::ptr::read_unaligned(input.as_ptr().cast::<NativeAdrenoAbiBoCpuMap>()) };
                    let (size, user_address, mut kh, mut res_id, existing_ptr) = {
                        let bo = self
                            .bos
                            .get(&req.handle)
                            .ok_or(XnuAdrenoError::InvalidArgument("BO_CPU_MAP unknown handle"))?;
                        (bo.size, bo.user_address, bo.kernel_handle, bo.res_id, bo.cpu_ptr)
                    };
                    if user_address == 0 && existing_ptr.is_null() {
                        if kh == 0 {
                            let (new_kh, new_res) = self.create_blob_for_bo(
                                size,
                                0,
                                0,
                                map_perm::READ | map_perm::WRITE,
                                true,
                                abi_method,
                            )?;
                            kh = new_kh;
                            res_id = new_res;
                            if let Some(bo) = self.bos.get_mut(&req.handle) {
                                bo.kernel_handle = kh;
                                bo.res_id = res_id;
                            }
                        }
                        let map_in = VirtgpuHandle { handle: kh, pad: 0 };
                        let mut map_rep = VirtgpuMapReply::default();
                        self.vg_call(
                            DROIDVM_VIRTGPU_MAP,
                            pod_bytes(&map_in),
                            pod_bytes_mut(&mut map_rep),
                            abi_method,
                        )?;
                        if map_rep.address == 0 || map_rep.size < size {
                            return Err(XnuAdrenoError::IoKitError {
                                method: abi_method,
                                status: -1,
                            });
                        }
                        self.msm_set_bo_name(res_id, b"map\0");
                        if let Some(bo) = self.bos.get_mut(&req.handle) {
                            bo.cpu_ptr = map_rep.address as *mut u8;
                            bo.cpu_size = map_rep.size as usize;
                        }
                    }
                    let rep = NativeAdrenoAbiBoCpuMapReply {
                        token: req.handle as u32,
                        reserved: 0,
                        bytes: size,
                    };
                    let b = as_bytes(&rep);
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::BO_CPU_UNMAP => Ok(0),
                method::BO_FREE => {
                    if input.len() < size_of::<NativeAdrenoAbiBoFree>() {
                        return Err(XnuAdrenoError::InvalidArgument("BO_FREE input too small"));
                    }
                    let req = unsafe { core::ptr::read_unaligned(input.as_ptr().cast::<NativeAdrenoAbiBoFree>()) };
                    if let Some(bo) = self.bos.remove(&req.handle) {
                        if bo.kernel_handle != 0 {
                            if bo.iova != 0 && bo.res_id != 0 {
                                let _ = self.msm_set_iova(bo.res_id, 0, abi_method);
                            }
                            let close = VirtgpuHandle {
                                handle: bo.kernel_handle,
                                pad: 0,
                            };
                            let _ = self.vg_call(
                                DROIDVM_VIRTGPU_GEM_CLOSE,
                                pod_bytes(&close),
                                &mut [],
                                abi_method,
                            );
                        }
                    }
                    Ok(0)
                }
                method::SUBMIT => {
                    if input.len() < 32 {
                        return Err(XnuAdrenoError::InvalidArgument("SUBMIT input too small"));
                    }
                    let buffer_count = u32::from_le_bytes(input[0..4].try_into().unwrap()) as usize;
                    let queue = u64::from_le_bytes(input[8..16].try_into().unwrap()) as u32;
                    let buf_stride = size_of::<NativeAdrenoAbiSubmitBuffer>();
                    if 32 + buffer_count * buf_stride > input.len() {
                        return Err(XnuAdrenoError::InvalidArgument("SUBMIT buffer_count out of range"));
                    }
                    let mut ibs = Vec::with_capacity(buffer_count);
                    for i in 0..buffer_count {
                        let off = 32 + i * buf_stride;
                        ibs.push(unsafe {
                            core::ptr::read_unaligned(
                                input.as_ptr().add(off).cast::<NativeAdrenoAbiSubmitBuffer>(),
                            )
                        });
                    }
                    let host_fence = self.submit_ibs_and_accesses(queue, &ibs, &[], false, abi_method)?;
                    let rep = NativeAdrenoAbiSubmitReply { fence: host_fence };
                    let b = as_bytes(&rep);
                    if output.len() < b.len() {
                        return Err(XnuAdrenoError::InvalidArgument("SUBMIT output too small"));
                    }
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::SUBMIT_MANIFEST => {
                    if input.len() < size_of::<NativeAdrenoAbiSubmitManifest>() {
                        return Err(XnuAdrenoError::InvalidArgument("SUBMIT_MANIFEST input too small"));
                    }
                    let req = unsafe {
                        core::ptr::read_unaligned(input.as_ptr().cast::<NativeAdrenoAbiSubmitManifest>())
                    };
                    let bcnt = (req.base.buffer_count as usize).min(req.base.buffers.len());
                    let acnt = (req.access_count as usize).min(req.accesses.len());
                    let complete = (req.manifest_flags & manifest_flags::COMPLETE) != 0;
                    let mut accesses = Vec::with_capacity(acnt);
                    for a in &req.accesses[..acnt] {
                        accesses.push((a.handle, a.pages_and_flags));
                    }
                    let host_fence = self.submit_ibs_and_accesses(
                        req.base.queue as u32,
                        &req.base.buffers[..bcnt],
                        &accesses,
                        complete,
                        abi_method,
                    )?;
                    let rep = NativeAdrenoAbiSubmitReply { fence: host_fence };
                    let b = as_bytes(&rep);
                    if output.len() < b.len() {
                        return Err(XnuAdrenoError::InvalidArgument("SUBMIT_MANIFEST output too small"));
                    }
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::SUBMIT_MANIFEST_FLEX => {
                    let hdr_sz = size_of::<NativeAdrenoAbiSubmitManifestFlexHdr>();
                    if input.len() < hdr_sz {
                        return Err(XnuAdrenoError::InvalidArgument("SUBMIT_MANIFEST_FLEX header too small"));
                    }
                    let hdr = unsafe {
                        core::ptr::read_unaligned(input.as_ptr().cast::<NativeAdrenoAbiSubmitManifestFlexHdr>())
                    };
                    let bcnt = hdr.buffer_count as usize;
                    let acnt = hdr.access_count as usize;
                    let buf_stride = size_of::<NativeAdrenoAbiSubmitBuffer>();
                    let acc_stride = size_of::<NativeAdrenoAbiSubmitAccess>();
                    let need = hdr_sz + bcnt * buf_stride + acnt * acc_stride;
                    if need > input.len() {
                        return Err(XnuAdrenoError::InvalidArgument("SUBMIT_MANIFEST_FLEX payload too small"));
                    }
                    let mut ibs = Vec::with_capacity(bcnt);
                    for i in 0..bcnt {
                        let off = hdr_sz + i * buf_stride;
                        ibs.push(unsafe {
                            core::ptr::read_unaligned(
                                input.as_ptr().add(off).cast::<NativeAdrenoAbiSubmitBuffer>(),
                            )
                        });
                    }
                    let mut accesses = Vec::with_capacity(acnt);
                    let acc_base = hdr_sz + bcnt * buf_stride;
                    for i in 0..acnt {
                        let off = acc_base + i * acc_stride;
                        let a = unsafe {
                            core::ptr::read_unaligned(
                                input.as_ptr().add(off).cast::<NativeAdrenoAbiSubmitAccess>(),
                            )
                        };
                        accesses.push((a.handle, a.pages_and_flags));
                    }
                    let complete = (hdr.manifest_flags & manifest_flags::COMPLETE) != 0;
                    let host_fence = self.submit_ibs_and_accesses(
                        hdr.queue as u32,
                        &ibs,
                        &accesses,
                        complete,
                        abi_method,
                    )?;
                    let rep = NativeAdrenoAbiSubmitReply { fence: host_fence };
                    let b = as_bytes(&rep);
                    if output.len() < b.len() {
                        return Err(XnuAdrenoError::InvalidArgument("SUBMIT_MANIFEST_FLEX output too small"));
                    }
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::WAIT_FENCE => {
                    if input.len() < size_of::<NativeAdrenoAbiWaitFence>() {
                        return Err(XnuAdrenoError::InvalidArgument("WAIT_FENCE input too small"));
                    }
                    let req = unsafe { core::ptr::read_unaligned(input.as_ptr().cast::<NativeAdrenoAbiWaitFence>()) };
                    wait_fence_tunnel_raw(self.connect, self.selector, req.fence, req.timeout_ns)?;
                    Ok(0)
                }
                method::GET_TIMESTAMP => {
                    let ticks = unsafe { clock_gettime_nsec_np(8 /* CLOCK_UPTIME_RAW */) };
                    let rep = NativeAdrenoAbiTimestamp { ticks };
                    let b = as_bytes(&rep);
                    if output.len() < b.len() {
                        return Err(XnuAdrenoError::InvalidArgument("GET_TIMESTAMP output too small"));
                    }
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::GET_STATUS => {
                    let faults = self.msm_get_param(MSM_PARAM_FAULTS).unwrap_or(0);
                    let rep = NativeAdrenoAbiStatus { faults, suspends: 0 };
                    let b = as_bytes(&rep);
                    if output.len() < b.len() {
                        return Err(XnuAdrenoError::InvalidArgument("GET_STATUS output too small"));
                    }
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::GET_SURFACE_GEN => {
                    let rep = NativeAdrenoAbiSurfaceGenReply { surface_gen: 0 };
                    let b = as_bytes(&rep);
                    if output.len() < b.len() {
                        return Err(XnuAdrenoError::InvalidArgument("GET_SURFACE_GEN output too small"));
                    }
                    output[..b.len()].copy_from_slice(b);
                    Ok(b.len())
                }
                method::SET_PRIORITY | method::NOTE | method::SET_METADATA | method::GET_METADATA => {
                    Ok(0)
                }
                _ => Err(XnuAdrenoError::UnsupportedMethod(abi_method)),
            }
        }

        fn map_cpu_view(&mut self, token: u32) -> Result<(*mut u8, usize), XnuAdrenoError> {
            let bo = self
                .bos
                .get(&(token as u64))
                .ok_or(XnuAdrenoError::InvalidArgument("map_cpu_view unknown token"))?;
            if bo.cpu_ptr.is_null() || bo.cpu_size == 0 {
                return Err(XnuAdrenoError::IoKitError {
                    method: method::BO_CPU_MAP,
                    status: -1,
                });
            }
            Ok((bo.cpu_ptr, bo.cpu_size))
        }

        fn unmap_cpu_view(&mut self, _token: u32, _addr: *mut u8) -> Result<(), XnuAdrenoError> {
            Ok(())
        }
    }
}
