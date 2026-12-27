//! Native Windows Media Foundation (`IMFSourceReader`) video & animated artwork decoder.
//!
//! Used automatically when `ffmpeg.exe` is not installed on the user's machine or when
//! `ffmpeg` fails to start/decode, so Music Video and Animated Artwork work out-of-the-box on
//! clean Windows 10/11 systems (including Intel UHD iGPUs).

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::thread;
    use std::time::Duration;

    use rl_media::video::{
        VideoDecoderConfig, VideoFrameRgba, VideoMemoryGuard, fit_video_dimensions,
    };
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::Media::MediaFoundation::{
        IMF2DBuffer, IMFAttributes, IMFMediaBuffer, IMFSample, IMFSourceReader,
        MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_GEOMETRIC_APERTURE, MF_MT_MAJOR_TYPE,
        MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
        MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
        MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
        MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
        MFCreateSourceReaderFromURL, MFMediaType_Video, MFSTARTUP_FULL, MFStartup,
        MFVideoArea, MFVideoFormat_RGB32,
    };
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::core::{GUID, HSTRING, Interface};

    fn ensure_mf_started() -> Result<(), String> {
        static MF_INIT: OnceLock<Result<(), String>> = OnceLock::new();
        MF_INIT
            .get_or_init(|| {
                // SAFETY: `MFSTARTUP_FULL` initializes networking as well as codecs/transforms,
                // required for `MFCreateSourceReaderFromURL` on `http://127.0.0.1` fMP4 streams.
                // Initialized once per process so detached worker threads never race `MFShutdown`.
                unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
                    .map_err(|e| format!("MFStartup failed: {e}"))
            })
            .clone()
    }

    struct ComMfGuard {
        uninit_com: bool,
    }

    impl ComMfGuard {
        fn init() -> Result<Self, String> {
            // SAFETY: Initializes COM MTA on this dedicated worker thread. `RPC_E_CHANGED_MODE`
            // means COM is already initialized with a different apartment model, which is valid
            // without matching `CoUninitialize`.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let uninit_com = if hr.is_ok() {
                true
            } else if hr == RPC_E_CHANGED_MODE {
                false
            } else {
                return Err(format!("CoInitializeEx failed: {hr}"));
            };

            if let Err(e) = ensure_mf_started() {
                if uninit_com {
                    // SAFETY: `uninit_com` is true only when `CoInitializeEx` succeeded above.
                    unsafe { CoUninitialize() };
                }
                return Err(e);
            }

            Ok(Self { uninit_com })
        }
    }

    impl Drop for ComMfGuard {
        fn drop(&mut self) {
            if self.uninit_com {
                // SAFETY: Paired with `CoInitializeEx` above.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct Buffer2DGuard<'a>(&'a IMF2DBuffer);
    impl Drop for Buffer2DGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Always pairs `Lock2D` with `Unlock2D` when scope exits.
            let _ = unsafe { self.0.Unlock2D() };
        }
    }

    struct BufferLinearGuard<'a>(&'a IMFMediaBuffer);
    impl Drop for BufferLinearGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: Always pairs `Lock` with `Unlock` when scope exits.
            let _ = unsafe { self.0.Unlock() };
        }
    }

    /// Converts MF `RGB32` (`BGRX` little-endian bytes `[B, G, R, X]`) to tightly packed `RGBA8`
    /// with optional bilinear downscaling/resizing. Supports negative strides (bottom-up DIBs).
    ///
    /// # Safety
    /// `src_top_row` must point to row `0` in visual top-to-bottom order and remain valid for
    /// rows `0..src_h` stepped by `stride_bytes` (`abs(stride_bytes) >= src_w * 4`).
    pub(crate) unsafe fn bgra_to_rgba_scale(
        src_top_row: *const u8,
        src_w: u32,
        src_h: u32,
        stride_bytes: isize,
        dst_w: u32,
        dst_h: u32,
        dst: &mut [u8],
    ) {
        if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
            return;
        }
        let need_bytes = (dst_w as usize)
            .saturating_mul(dst_h as usize)
            .saturating_mul(4);
        if dst.len() < need_bytes {
            return;
        }

        if src_w == dst_w && src_h == dst_h {
            let row_bytes = (dst_w as usize) * 4;
            for y in 0..dst_h as usize {
                // SAFETY: Caller guarantees `src_top_row.offset(y * stride_bytes)` spans `src_w * 4` bytes.
                let src_row = unsafe {
                    std::slice::from_raw_parts(
                        src_top_row.offset((y as isize) * stride_bytes),
                        row_bytes,
                    )
                };
                let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
                for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
            return;
        }

        // Fixed-point 16.16 bilinear sampling across rows.
        let max_sx = (src_w - 1) as isize;
        let max_sy = (src_h - 1) as isize;
        let mut x_map = Vec::with_capacity(dst_w as usize);
        for dx in 0..dst_w {
            let fx = if dst_w > 1 && src_w > 1 {
                ((dx as u64) * ((src_w as u64 - 1) << 16)) / ((dst_w as u64) - 1)
            } else {
                0
            };
            let x0 = ((fx >> 16) as isize).min(max_sx);
            let x1 = (x0 + 1).min(max_sx);
            let wx = (fx & 0xFFFF) as u32;
            x_map.push(((x0 as usize) * 4, (x1 as usize) * 4, wx));
        }

        let dst_stride = (dst_w as usize) * 4;
        let src_row_bytes = (src_w as usize) * 4;
        for dy in 0..dst_h {
            let fy = if dst_h > 1 && src_h > 1 {
                ((dy as u64) * ((src_h as u64 - 1) << 16)) / ((dst_h as u64) - 1)
            } else {
                0
            };
            let y0 = ((fy >> 16) as isize).min(max_sy);
            let y1 = (y0 + 1).min(max_sy);
            let wy = (fy & 0xFFFF) as u32;
            let inv_wy = 65_536 - wy;

            // SAFETY: Caller guarantees valid source rows at offsets `y0 * stride_bytes` and `y1 * stride_bytes`.
            let (row0, row1) = unsafe {
                (
                    std::slice::from_raw_parts(
                        src_top_row.offset(y0 * stride_bytes),
                        src_row_bytes,
                    ),
                    std::slice::from_raw_parts(
                        src_top_row.offset(y1 * stride_bytes),
                        src_row_bytes,
                    ),
                )
            };

            let dst_row = &mut dst[(dy as usize) * dst_stride..(dy as usize + 1) * dst_stride];
            for (&(i0, i1, wx), d) in x_map.iter().zip(dst_row.chunks_exact_mut(4)) {
                let inv_wx = 65_536 - wx;
                let w00 = (inv_wx as u64 * inv_wy as u64) >> 16;
                let w10 = (wx as u64 * inv_wy as u64) >> 16;
                let w01 = (inv_wx as u64 * wy as u64) >> 16;
                let w11 = (wx as u64 * wy as u64) >> 16;

                let r = (u64::from(row0[i0 + 2]) * w00
                    + u64::from(row0[i1 + 2]) * w10
                    + u64::from(row1[i0 + 2]) * w01
                    + u64::from(row1[i1 + 2]) * w11
                    + 32_768)
                    >> 16;
                let g = (u64::from(row0[i0 + 1]) * w00
                    + u64::from(row0[i1 + 1]) * w10
                    + u64::from(row1[i0 + 1]) * w01
                    + u64::from(row1[i1 + 1]) * w11
                    + 32_768)
                    >> 16;
                let b = (u64::from(row0[i0]) * w00
                    + u64::from(row0[i1]) * w10
                    + u64::from(row1[i0]) * w01
                    + u64::from(row1[i1]) * w11
                    + 32_768)
                    >> 16;

                d[0] = r.min(255) as u8;
                d[1] = g.min(255) as u8;
                d[2] = b.min(255) as u8;
                d[3] = 255;
            }
        }
    }

    /// Clamps Media Foundation's active display aperture against coded macroblock dimensions.
    ///
    /// Returns `(crop_x, crop_y, vis_w, vis_h)`. When Intel/AMD MFTs expand a non-mod-16 stream
    /// (e.g. `540x540` -> `544x544` or `1080` -> `1088`), trailing pixels contain YUV=0 green/pink
    /// padding; cropping to the display aperture or native coded size removes the green edge bar.
    pub(crate) fn clamp_display_aperture(
        coded_w: u32,
        coded_h: u32,
        aperture: Option<(i32, i32, i32, i32)>,
        fallback_dims: Option<(u32, u32)>,
    ) -> (u32, u32, u32, u32) {
        if coded_w == 0 || coded_h == 0 {
            return (0, 0, coded_w, coded_h);
        }
        if let Some((ox, oy, aw, ah)) = aperture
            && ox >= 0
            && oy >= 0
            && aw > 0
            && ah > 0
        {
            let ux = ox as u32;
            let uy = oy as u32;
            let uw = aw as u32;
            let uh = ah as u32;
            if ux < coded_w
                && uy < coded_h
                && ux.saturating_add(uw) <= coded_w
                && uy.saturating_add(uh) <= coded_h
            {
                return (ux, uy, uw, uh);
            }
        }
        if let Some((fw, fh)) = fallback_dims
            && fw > 0
            && fh > 0
            && fw <= coded_w
            && fh <= coded_h
            && coded_w - fw <= 64
            && coded_h - fh <= 64
        {
            return (0, 0, fw, fh);
        }
        (0, 0, coded_w, coded_h)
    }

    /// Extracts and scales a cropped sub-rectangle `(crop_x, crop_y, vis_w, vis_h)` from a
    /// `BGRX` surface whose full top-to-bottom buffer starts at `top_row` with `stride_bytes`.
    ///
    /// # Safety
    /// `top_row` must point to row `0` in top-to-bottom order and remain valid for `coded_h` rows
    /// of step `stride_bytes`, with `(crop_x + vis_w) * 4 <= abs(stride_bytes)` and
    /// `crop_y + vis_h <= coded_h`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn extract_cropped_bgra_region(
        top_row: *const u8,
        coded_w: u32,
        coded_h: u32,
        crop_x: u32,
        crop_y: u32,
        vis_w: u32,
        vis_h: u32,
        stride_bytes: isize,
        dst_w: u32,
        dst_h: u32,
        dst: &mut [u8],
    ) {
        if coded_w == 0
            || coded_h == 0
            || vis_w == 0
            || vis_h == 0
            || crop_x.saturating_add(vis_w) > coded_w
            || crop_y.saturating_add(vis_h) > coded_h
        {
            return;
        }
        // SAFETY: Bounds validated above; offset moves to visual `(crop_x, crop_y)`.
        let cropped_ptr =
            unsafe { top_row.offset((crop_y as isize) * stride_bytes + (crop_x as isize) * 4) };
        // SAFETY: `cropped_ptr` spans `(vis_w, vis_h)` rows within `coded_w x coded_h` at `stride_bytes`.
        unsafe {
            bgra_to_rgba_scale(cropped_ptr, vis_w, vis_h, stride_bytes, dst_w, dst_h, dst);
        }
    }

    struct SourceReaderState {
        reader: IMFSourceReader,
        coded_w: u32,
        coded_h: u32,
        crop_x: u32,
        crop_y: u32,
        vis_w: u32,
        vis_h: u32,
        default_stride: i32,
        native_dims: Option<(u32, u32)>,
    }

    fn read_video_area(
        mt: &windows::Win32::Media::MediaFoundation::IMFMediaType,
        key: &GUID,
    ) -> Option<(i32, i32, i32, i32)> {
        let mut buf = [0_u8; std::mem::size_of::<MFVideoArea>()];
        let mut blob_len: u32 = 0;
        // SAFETY: `mt` is a valid `IMFMediaType` and `buf` holds exactly `sizeof::<MFVideoArea>()`.
        unsafe { mt.GetBlob(key, &mut buf, Some(&mut blob_len)) }.ok()?;
        if (blob_len as usize) < std::mem::size_of::<MFVideoArea>() {
            return None;
        }
        // SAFETY: `read_unaligned` safely reads `MFVideoArea` from byte array.
        let area = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<MFVideoArea>()) };
        Some((
            i32::from(area.OffsetX.value),
            i32::from(area.OffsetY.value),
            area.Area.cx,
            area.Area.cy,
        ))
    }

    fn read_media_type_geometry(
        mt: &windows::Win32::Media::MediaFoundation::IMFMediaType,
        native_dims: Option<(u32, u32)>,
    ) -> Option<(u32, u32, u32, u32, u32, u32, i32)> {
        // SAFETY: `mt` is a valid `IMFMediaType` COM object initialized on this thread.
        let packed_size = unsafe { mt.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
        let coded_w = (packed_size >> 32) as u32;
        let coded_h = (packed_size & 0xFFFF_FFFF) as u32;
        if coded_w == 0 || coded_h == 0 {
            return None;
        }
        // SAFETY: Query optional `MF_MT_DEFAULT_STRIDE`, falling back to packed `coded_w * 4`.
        let stride = unsafe { mt.GetUINT32(&MF_MT_DEFAULT_STRIDE) }
            .map(|raw| raw as i32)
            .unwrap_or_else(|_| (coded_w as i32).saturating_mul(4));
        let aperture = read_video_area(mt, &MF_MT_MINIMUM_DISPLAY_APERTURE)
            .or_else(|| read_video_area(mt, &MF_MT_GEOMETRIC_APERTURE));
        let (crop_x, crop_y, vis_w, vis_h) =
            clamp_display_aperture(coded_w, coded_h, aperture, native_dims);
        Some((coded_w, coded_h, crop_x, crop_y, vis_w, vis_h, stride))
    }

    fn open_source_reader(input_url: &str, try_hw: bool) -> Result<SourceReaderState, String> {
        let stream_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let all_streams = MF_SOURCE_READER_ALL_STREAMS.0 as u32;

        // SAFETY: Creates Media Foundation attribute store on the worker thread.
        let mut attrs: Option<IMFAttributes> = None;
        unsafe { MFCreateAttributes(&mut attrs, 3) }
            .map_err(|e| format!("MFCreateAttributes failed: {e}"))?;
        let attrs = attrs.ok_or_else(|| "MFCreateAttributes returned null".to_string())?;
        // SAFETY: Standard documented `IMFSourceReader` attributes.
        unsafe {
            let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, u32::from(try_hw));
        }

        let wide_url = HSTRING::from(input_url);
        // SAFETY: `wide_url` is a valid NUL-terminated UTF-16 `HSTRING` and `attrs` is valid.
        let reader = unsafe { MFCreateSourceReaderFromURL(&wide_url, &attrs) }
            .map_err(|e| format!("MFCreateSourceReaderFromURL failed: {e}"))?;

        // SAFETY: Select only the first video stream so audio/subtitle streams aren't decoded.
        unsafe {
            let _ = reader.SetStreamSelection(all_streams, false);
            reader
                .SetStreamSelection(stream_idx, true)
                .map_err(|e| format!("MF SetStreamSelection failed: {e}"))?;
        }

        // Capture native coded dimensions before color-conversion MFT expansion (if present).
        let native_dims = unsafe { reader.GetNativeMediaType(stream_idx, 0) }
            .ok()
            .and_then(|nt| {
                let sz = unsafe { nt.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
                let nw = (sz >> 32) as u32;
                let nh = (sz & 0xFFFF_FFFF) as u32;
                (nw > 0 && nh > 0).then_some((nw, nh))
            });

        // SAFETY: Request uncompressed RGB32 (`BGRX`) frames via Media Foundation video processor.
        let out_type =
            unsafe { MFCreateMediaType() }.map_err(|e| format!("MFCreateMediaType failed: {e}"))?;
        unsafe {
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("MF SetGUID major failed: {e}"))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| format!("MF SetGUID subtype failed: {e}"))?;
            reader
                .SetCurrentMediaType(stream_idx, None, &out_type)
                .map_err(|e| format!("MF SetCurrentMediaType(RGB32) failed: {e}"))?;
        }

        // SAFETY: Query negotiated output width/height/stride/aperture after `SetCurrentMediaType`.
        let cur_type = unsafe { reader.GetCurrentMediaType(stream_idx) }
            .map_err(|e| format!("MF GetCurrentMediaType failed: {e}"))?;
        let (coded_w, coded_h, crop_x, crop_y, vis_w, vis_h, default_stride) =
            read_media_type_geometry(&cur_type, native_dims)
                .ok_or_else(|| "MF negotiated zero video dimensions".to_string())?;
        let effective_native = native_dims.or(Some((vis_w, vis_h)));

        Ok(SourceReaderState {
            reader,
            coded_w,
            coded_h,
            crop_x,
            crop_y,
            vis_w,
            vis_h,
            default_stride,
            native_dims: effective_native,
        })
    }

    fn open_with_hw_fallback(input_url: &str) -> Result<(SourceReaderState, bool), String> {
        match open_source_reader(input_url, true) {
            Ok(state) => Ok((state, true)),
            Err(hw_err) => open_source_reader(input_url, false)
                .map(|state| (state, false))
                .map_err(|sw_err| format!("{hw_err}; sw fallback: {sw_err}")),
        }
    }

    fn seek_source_reader(reader: &IMFSourceReader, pos_ms: i64) -> Result<(), String> {
        let pos_100ns = pos_ms.max(0).saturating_mul(10_000);
        let pv = PROPVARIANT::from(pos_100ns);
        // SAFETY: `GUID::zeroed()` selects `GUID_NULL` (100ns time units) and `pv` is a valid `VT_I8`.
        unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &pv) }
            .map_err(|e| format!("MF SetCurrentPosition({pos_ms}ms) failed: {e}"))
    }

    fn extract_sample_rgba(
        sample: &IMFSample,
        state: &SourceReaderState,
        dst_w: u32,
        dst_h: u32,
        dst: &mut [u8],
    ) -> bool {
        // SAFETY: `ConvertToContiguousBuffer` returns a valid locked-on-demand buffer.
        let Ok(buf) = (unsafe { sample.ConvertToContiguousBuffer() }) else {
            return false;
        };

        if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
            let mut scanline0: *mut u8 = std::ptr::null_mut();
            let mut pitch: i32 = 0;
            // SAFETY: Paired with `_guard` (`Buffer2DGuard`) which calls `Unlock2D`.
            if unsafe { buf2d.Lock2D(&mut scanline0, &mut pitch) }.is_ok() {
                let _guard = Buffer2DGuard(&buf2d);
                if !scanline0.is_null() && pitch.unsigned_abs() as u32 >= state.coded_w * 4 {
                    // SAFETY: `Lock2D` yields `scanline0` pointing to visual row 0; `pitch` spans
                    // `coded_w x coded_h` rows and `(crop_x, crop_y, vis_w, vis_h)` lies within it.
                    unsafe {
                        extract_cropped_bgra_region(
                            scanline0,
                            state.coded_w,
                            state.coded_h,
                            state.crop_x,
                            state.crop_y,
                            state.vis_w,
                            state.vis_h,
                            pitch as isize,
                            dst_w,
                            dst_h,
                            dst,
                        );
                    }
                    return true;
                }
            }
        }

        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut cur_len: u32 = 0;
        // SAFETY: Paired with `_guard` (`BufferLinearGuard`) which calls `Unlock`.
        if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_err() {
            return false;
        }
        let _guard = BufferLinearGuard(&buf);
        let stride_bytes = if state.default_stride != 0 {
            state.default_stride as isize
        } else {
            (state.coded_w as isize) * 4
        };
        let abs_stride = stride_bytes.unsigned_abs();
        let need_total = abs_stride.saturating_mul(state.coded_h as usize);
        if ptr.is_null()
            || abs_stride < (state.coded_w as usize) * 4
            || (cur_len as usize) < need_total
        {
            return false;
        }
        let top_row = if stride_bytes < 0 {
            // SAFETY: For negative default stride on linear buffers, memory starts at bottom row.
            unsafe { ptr.add(((state.coded_h as usize).saturating_sub(1)) * abs_stride) }
        } else {
            ptr
        };
        // SAFETY: `top_row` and `stride_bytes` cover `coded_w x coded_h` rows; crop rect is clamped.
        unsafe {
            extract_cropped_bgra_region(
                top_row,
                state.coded_w,
                state.coded_h,
                state.crop_x,
                state.crop_y,
                state.vis_w,
                state.vis_h,
                stride_bytes,
                dst_w,
                dst_h,
                dst,
            );
        }
        true
    }

    /// Tracks non-looping Music Video Media Foundation timestamps and recovers monotonically
    /// if a mid-stream source reconnect or fragment boundary resets raw sample timestamps backward.
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct MfMvPtsTracker {
        base_ms: i64,
        first_raw_ts_ms: Option<i64>,
        prev_raw_ts_ms: Option<i64>,
        pts_offset_ms: i64,
        last_emitted_pts_ms: i64,
    }

    impl MfMvPtsTracker {
        pub(crate) fn new(base_ms: i64) -> Self {
            let clamped = base_ms.max(0);
            Self {
                base_ms: clamped,
                first_raw_ts_ms: None,
                prev_raw_ts_ms: None,
                pts_offset_ms: clamped,
                last_emitted_pts_ms: clamped,
            }
        }

        pub(crate) fn next_pts(&mut self, sample_ts_ms: i64, frame_interval_ms: i64) -> i64 {
            let raw = sample_ts_ms.max(0);
            if let Some(prev_raw) = self.prev_raw_ts_ms
                && raw.saturating_add(500) < prev_raw
            {
                self.first_raw_ts_ms = Some(raw);
                self.pts_offset_ms = self
                    .last_emitted_pts_ms
                    .saturating_add(frame_interval_ms.max(1));
            }
            let origin = *self.first_raw_ts_ms.get_or_insert(raw);
            let rel = raw.saturating_sub(origin);
            let pts = self.pts_offset_ms.saturating_add(rel).max(self.base_ms);
            self.prev_raw_ts_ms = Some(raw);
            self.last_emitted_pts_ms = pts;
            pts
        }
    }

    /// Native Windows Media Foundation decoder matching [`rl_media::video::FfmpegVideoDecoder`].
    pub struct WindowsMfVideoDecoder {
        guard: Arc<Mutex<VideoMemoryGuard>>,
        wake_cv: Arc<Condvar>,
        buf_pool: Arc<Mutex<Vec<Vec<u8>>>>,
        stop_flag: Arc<AtomicBool>,
        paused_flag: Arc<AtomicBool>,
        eof_flag: Arc<AtomicBool>,
        last_error: Arc<Mutex<Option<String>>>,
        config: VideoDecoderConfig,
        out_w: Arc<AtomicU32>,
        out_h: Arc<AtomicU32>,
    }

    impl WindowsMfVideoDecoder {
        pub fn start(input_url_or_path: &str, config: VideoDecoderConfig) -> Result<Self, String> {
            Self::start_with_options(input_url_or_path, 0, 0, true, config)
        }

        pub fn start_with_options(
            input_url_or_path: &str,
            pts_base_ms: i64,
            target_start_ms: i64,
            seek_input: bool,
            config: VideoDecoderConfig,
        ) -> Result<Self, String> {
            let is_http = input_url_or_path.starts_with("http://")
                || input_url_or_path.starts_with("https://");
            if !is_http && !std::path::Path::new(input_url_or_path).is_file() {
                return Err(format!("MF input file not found: {input_url_or_path}"));
            }

            let max_w = config.max_width.clamp(64, 1920) & !1;
            let max_h = config.max_height.clamp(64, 1080) & !1;
            let fps = config.target_fps.clamp(1, 60);
            let max_frames = config.max_frames.clamp(2, 48);
            let pool_cap = max_frames.min(2);
            let base_clamped = pts_base_ms.max(0);
            let target_clamped = target_start_ms.max(base_clamped);
            let skip_until_ms = target_clamped.saturating_sub(40);

            let stop_flag = Arc::new(AtomicBool::new(false));
            let paused_flag = Arc::new(AtomicBool::new(false));
            let eof_flag = Arc::new(AtomicBool::new(false));
            let last_error = Arc::new(Mutex::new(None::<String>));
            let wake_cv = Arc::new(Condvar::new());
            let buf_pool = Arc::new(Mutex::new(Vec::<Vec<u8>>::with_capacity(pool_cap)));
            let out_w_atomic = Arc::new(AtomicU32::new(max_w));
            let out_h_atomic = Arc::new(AtomicU32::new(max_h));

            let provisional_bytes = (max_w as usize)
                .saturating_mul(max_h as usize)
                .saturating_mul(4);
            let guard = Arc::new(Mutex::new(VideoMemoryGuard::new(
                max_frames,
                config.max_memory_bytes.max(provisional_bytes),
            )));

            let input_owned = input_url_or_path.to_string();
            let loop_playback = config.loop_playback;
            let max_mem_cfg = config.max_memory_bytes;
            let guard_c = Arc::clone(&guard);
            let wake_c = Arc::clone(&wake_cv);
            let pool_c = Arc::clone(&buf_pool);
            let stop_c = Arc::clone(&stop_flag);
            let paused_c = Arc::clone(&paused_flag);
            let eof_c = Arc::clone(&eof_flag);
            let err_c = Arc::clone(&last_error);
            let out_w_c = Arc::clone(&out_w_atomic);
            let out_h_c = Arc::clone(&out_h_atomic);

            thread::Builder::new()
                .name("rl-mf-video".into())
                .spawn(move || {
                    let _com_mf = match ComMfGuard::init() {
                        Ok(g) => g,
                        Err(e) => {
                            if let Ok(mut eg) = err_c.lock() {
                                *eg = Some(e);
                            }
                            eof_c.store(true, Ordering::Release);
                            return;
                        }
                    };
                    if stop_c.load(Ordering::Relaxed) {
                        return;
                    }
                    let (mut src_state, mut using_hw) = match open_with_hw_fallback(&input_owned) {
                        Ok(s) => s,
                        Err(e) => {
                            if let Ok(mut eg) = err_c.lock() {
                                *eg = Some(e);
                            }
                            eof_c.store(true, Ordering::Release);
                            return;
                        }
                    };
                    if stop_c.load(Ordering::Relaxed) {
                        return;
                    }
                    if seek_input && base_clamped > 0 {
                        let _ = seek_source_reader(&src_state.reader, base_clamped);
                    }

                    let (out_w, out_h) =
                        fit_video_dimensions(src_state.vis_w, src_state.vis_h, max_w, max_h);
                    out_w_c.store(out_w, Ordering::Release);
                    out_h_c.store(out_h, Ordering::Release);
                    let frame_bytes = (out_w as usize)
                        .saturating_mul(out_h as usize)
                        .saturating_mul(4);
                    let guard_max_bytes = max_mem_cfg.max(frame_bytes);
                    if let Ok(mut g) = guard_c.lock() {
                        *g = VideoMemoryGuard::new(max_frames, guard_max_bytes);
                    }

                    let stream_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
                    let frame_interval_ms = (1_000_i64 / i64::from(fps)).max(8);
                    let mut pass_frames: u64 = 0;
                    let mut first_src_ts_ms: Option<i64> = None;
                    let mut loop_pts_offset_ms: i64 = 0;
                    let mut last_emitted_pts_ms: i64 = base_clamped;
                    let mut last_pushed_pts_ms: Option<i64> = None;
                    let mut mv_pts_tracker = MfMvPtsTracker::new(base_clamped);
                    let mut empty_reads: u32 = 0;

                    while !stop_c.load(Ordering::Relaxed) {
                        let mut flags: u32 = 0;
                        let mut ts_100ns: i64 = 0;
                        let mut sample_opt: Option<IMFSample> = None;
                        // SAFETY: Blocking synchronous read on our dedicated worker thread.
                        let read_res = unsafe {
                            src_state.reader.ReadSample(
                                stream_idx,
                                0,
                                None,
                                Some(&mut flags),
                                Some(&mut ts_100ns),
                                Some(&mut sample_opt),
                            )
                        };
                        if stop_c.load(Ordering::Relaxed) {
                            return;
                        }
                        if let Err(e) = read_res {
                            if using_hw && pass_frames == 0 {
                                match open_source_reader(&input_owned, false) {
                                    Ok(sw_state) => {
                                        src_state = sw_state;
                                        using_hw = false;
                                        if seek_input && base_clamped > 0 {
                                            let _ =
                                                seek_source_reader(&src_state.reader, base_clamped);
                                        }
                                        first_src_ts_ms = None;
                                        empty_reads = 0;
                                        continue;
                                    }
                                    Err(sw_err) => {
                                        if let Ok(mut eg) = err_c.lock() {
                                            *eg = Some(format!(
                                                "MF ReadSample failed: {e}; sw fallback: {sw_err}"
                                            ));
                                        }
                                        eof_c.store(true, Ordering::Release);
                                        return;
                                    }
                                }
                            }
                            if let Ok(mut eg) = err_c.lock() {
                                *eg = Some(format!("MF ReadSample failed: {e}"));
                            }
                            eof_c.store(true, Ordering::Release);
                            return;
                        }

                        if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0
                            && let Ok(cur_mt) =
                                unsafe { src_state.reader.GetCurrentMediaType(stream_idx) }
                            && let Some((cw, ch, cx, cy, vw, vh, nstride)) =
                                read_media_type_geometry(&cur_mt, src_state.native_dims)
                        {
                            src_state.coded_w = cw;
                            src_state.coded_h = ch;
                            src_state.crop_x = cx;
                            src_state.crop_y = cy;
                            src_state.vis_w = vw;
                            src_state.vis_h = vh;
                            src_state.default_stride = nstride;
                        }

                        if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                            if using_hw && pass_frames == 0 {
                                if let Ok(sw_state) = open_source_reader(&input_owned, false) {
                                    src_state = sw_state;
                                    using_hw = false;
                                    if seek_input && base_clamped > 0 {
                                        let _ = seek_source_reader(&src_state.reader, base_clamped);
                                    }
                                    first_src_ts_ms = None;
                                    empty_reads = 0;
                                    continue;
                                }
                            }
                            if loop_playback && pass_frames > 0 {
                                loop_pts_offset_ms =
                                    last_emitted_pts_ms.saturating_add(frame_interval_ms);
                                if seek_source_reader(&src_state.reader, 0).is_err() {
                                    match open_with_hw_fallback(&input_owned) {
                                        Ok((next_state, next_hw)) => {
                                            src_state = next_state;
                                            using_hw = next_hw;
                                        }
                                        Err(e) => {
                                            if let Ok(mut eg) = err_c.lock() {
                                                *eg = Some(e);
                                            }
                                            eof_c.store(true, Ordering::Release);
                                            return;
                                        }
                                    }
                                }
                                pass_frames = 0;
                                first_src_ts_ms = None;
                                empty_reads = 0;
                                continue;
                            }
                            eof_c.store(true, Ordering::Release);
                            return;
                        }

                        let Some(sample) = sample_opt else {
                            empty_reads = empty_reads.saturating_add(1);
                            if empty_reads > 32 {
                                eof_c.store(true, Ordering::Release);
                                return;
                            }
                            continue;
                        };
                        empty_reads = 0;

                        let sample_ts_ms = (ts_100ns / 10_000).max(0);
                        let pts_ms = if loop_playback {
                            let origin = *first_src_ts_ms.get_or_insert(sample_ts_ms);
                            let rel = sample_ts_ms.saturating_sub(origin);
                            let candidate = loop_pts_offset_ms.saturating_add(rel);
                            if pass_frames == 0 {
                                candidate
                            } else {
                                candidate.max(last_emitted_pts_ms.saturating_add(1))
                            }
                        } else if seek_input {
                            mv_pts_tracker
                                .next_pts(sample_ts_ms.max(base_clamped), frame_interval_ms)
                        } else {
                            mv_pts_tracker.next_pts(sample_ts_ms, frame_interval_ms)
                        };
                        last_emitted_pts_ms = pts_ms;
                        pass_frames = pass_frames.saturating_add(1);

                        if !loop_playback && pts_ms < skip_until_ms {
                            continue;
                        }
                        if let Some(prev_pts) = last_pushed_pts_ms
                            && pts_ms >= prev_pts
                            && pts_ms - prev_pts < frame_interval_ms.saturating_sub(4)
                        {
                            continue;
                        }

                        let mut buf = match pool_c
                            .lock()
                            .ok()
                            .and_then(|mut p| p.pop())
                            .filter(|b| b.len() == frame_bytes)
                        {
                            Some(b) => b,
                            None => {
                                let mut v = Vec::new();
                                if v.try_reserve_exact(frame_bytes).is_err() {
                                    eof_c.store(true, Ordering::Release);
                                    return;
                                }
                                v.resize(frame_bytes, 0);
                                v
                            }
                        };

                        if !extract_sample_rgba(&sample, &src_state, out_w, out_h, &mut buf) {
                            if let Ok(mut p) = pool_c.lock()
                                && p.len() < pool_cap
                            {
                                p.push(buf);
                            }
                            continue;
                        }
                        // Return the DXVA/D3D11 sample buffer to Media Foundation before entering
                        // backpressure wait so hardware decoder surface pools cannot stall.
                        drop(sample);
                        last_pushed_pts_ms = Some(pts_ms);

                        let Ok(mut g) = guard_c.lock() else {
                            return;
                        };
                        loop {
                            if stop_c.load(Ordering::Relaxed) {
                                return;
                            }
                            let is_paused = paused_c.load(Ordering::Relaxed);
                            let cap_hit = if is_paused {
                                !g.is_empty()
                            } else {
                                g.len() >= max_frames
                                    || g.total_bytes().saturating_add(frame_bytes) > guard_max_bytes
                            };
                            if !cap_hit {
                                let frame = VideoFrameRgba {
                                    width: out_w,
                                    height: out_h,
                                    pts_ms,
                                    rgba: std::mem::take(&mut buf),
                                };
                                let _ = g.push(frame);
                                break;
                            }
                            g = match wake_c.wait_timeout(g, Duration::from_millis(50)) {
                                Ok((next_g, _)) => next_g,
                                Err(_) => return,
                            };
                        }
                    }
                })
                .map_err(|e| format!("failed to spawn MF video thread: {e}"))?;

            Ok(Self {
                guard,
                wake_cv,
                buf_pool,
                stop_flag,
                paused_flag,
                eof_flag,
                last_error,
                config,
                out_w: out_w_atomic,
                out_h: out_h_atomic,
            })
        }

        pub fn set_paused(&self, paused: bool) {
            let was_paused = self.paused_flag.swap(paused, Ordering::Relaxed);
            if was_paused != paused {
                self.wake_cv.notify_all();
            }
        }

        pub fn is_eof(&self) -> bool {
            self.eof_flag.load(Ordering::Acquire)
                && self.guard.lock().map(|g| g.is_empty()).unwrap_or(true)
        }

        pub fn last_error(&self) -> Option<String> {
            self.last_error.lock().ok().and_then(|g| g.clone())
        }

        pub fn recycle_buffer(&self, buf: Vec<u8>) {
            let expected = (self.out_w.load(Ordering::Acquire) as usize)
                .saturating_mul(self.out_h.load(Ordering::Acquire) as usize)
                .saturating_mul(4);
            let pool_cap = self.config.max_frames.clamp(2, 16).min(2);
            if buf.len() == expected
                && let Ok(mut p) = self.buf_pool.lock()
                && p.len() < pool_cap
            {
                p.push(buf);
            }
        }

        pub fn pop_frame(&self) -> Option<VideoFrameRgba> {
            let popped = self.guard.lock().ok().and_then(|mut g| g.pop_front());
            if popped.is_some() {
                self.wake_cv.notify_one();
            }
            popped
        }

        pub fn peek_pts_ms(&self) -> Option<i64> {
            self.guard
                .lock()
                .ok()
                .and_then(|g| g.front().map(|f| f.pts_ms))
        }

        pub fn buffered_frames(&self) -> usize {
            self.guard.lock().map(|g| g.len()).unwrap_or(0)
        }
    }

    impl Drop for WindowsMfVideoDecoder {
        fn drop(&mut self) {
            self.stop_flag.store(true, Ordering::Relaxed);
            self.wake_cv.notify_all();
            if let Ok(mut g) = self.guard.lock() {
                g.clear();
            }
            if let Ok(mut p) = self.buf_pool.lock() {
                p.clear();
            }
            // Do NOT join `rl-mf-video` here: synchronous `MFCreateSourceReaderFromURL` /
            // `ReadSample` on a slow or stalled HTTP response would otherwise block the UI thread
            // and trigger Windows "Not Responding" hangs on seek/track-switch/close. The worker
            // checks `stop_flag` around every blocking call and tears down COM/MF cleanly on exit.
        }
    }

    // Touch `_c_void` keepalive check removed; ensure `c_void` isn't left unused.
    const _: usize = std::mem::size_of::<*mut c_void>();
}

#[cfg(target_os = "windows")]
pub use imp::WindowsMfVideoDecoder;

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Duration;

    #[test]
    fn bgra_to_rgba_scale_handles_positive_and_negative_stride() {
        // 2x2 image: top row [(B=10,G=20,R=30), (40,50,60)], bottom row [(70,80,90), (100,110,120)]
        let top_down: [u8; 16] = [
            10, 20, 30, 0, 40, 50, 60, 0, // row 0
            70, 80, 90, 0, 100, 110, 120, 0, // row 1
        ];
        let mut out = vec![0_u8; 16];
        // SAFETY: `top_down` is valid for 2 rows of stride +8.
        unsafe {
            imp::bgra_to_rgba_scale(top_down.as_ptr(), 2, 2, 8, 2, 2, &mut out);
        }
        assert_eq!(out[0..4], [30, 20, 10, 255]);
        assert_eq!(out[12..16], [120, 110, 100, 255]);

        // Bottom-up representation (row 1 stored before row 0 in memory) with negative stride -8.
        let bottom_up: [u8; 16] = [
            70, 80, 90, 0, 100, 110, 120, 0, // bottom row first
            10, 20, 30, 0, 40, 50, 60, 0, // top row second
        ];
        let mut out_neg = vec![0_u8; 16];
        // SAFETY: `bottom_up.as_ptr().add(8)` points to top row; stride -8 reaches bottom row.
        unsafe {
            imp::bgra_to_rgba_scale(bottom_up.as_ptr().add(8), 2, 2, -8, 2, 2, &mut out_neg);
        }
        assert_eq!(out_neg, out);

        // Downscale 2x2 -> 1x1 preserves valid RGBA alpha=255.
        let mut scaled = vec![0_u8; 4];
        // SAFETY: `top_down` is valid for 2x2 stride 8.
        unsafe {
            imp::bgra_to_rgba_scale(top_down.as_ptr(), 2, 2, 8, 1, 1, &mut scaled);
        }
        assert_eq!(scaled[3], 255);
        assert!(scaled[0] > 0 && scaled[1] > 0 && scaled[2] > 0);
    }

    #[test]
    fn mf_decoder_rejects_missing_file_cleanly() {
        let missing = std::env::temp_dir().join("record_labs_nonexistent_mf_video.mp4");
        let cfg = rl_media::video::VideoDecoderConfig {
            max_width: 128,
            max_height: 128,
            target_fps: 30,
            loop_playback: false,
            max_memory_bytes: 1024 * 1024,
            max_frames: 3,
            user_agent: None,
        };
        let res = WindowsMfVideoDecoder::start(&missing.to_string_lossy(), cfg);
        assert!(res.is_err());
    }

    #[test]
    fn mf_decoder_decodes_and_loops_real_h264_mp4() {
        let Some(ffmpeg) = rl_media::video::find_ffmpeg_binary() else {
            return;
        };
        let unique = format!(
            "rl-mf-test-{}-{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let mp4_path = std::env::temp_dir().join(unique);
        let gen_res = Command::new(&ffmpeg)
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=0.4:size=128x128:rate=30",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&mp4_path)
            .output();
        let Ok(out) = gen_res else {
            return;
        };
        if !out.status.success() || !mp4_path.is_file() {
            let _ = std::fs::remove_file(&mp4_path);
            return;
        }

        let cfg = rl_media::video::VideoDecoderConfig {
            max_width: 128,
            max_height: 128,
            target_fps: 30,
            loop_playback: true,
            max_memory_bytes: 2 * 1024 * 1024,
            max_frames: 4,
            user_agent: None,
        };
        let dec = WindowsMfVideoDecoder::start(&mp4_path.to_string_lossy(), cfg)
            .expect("WindowsMfVideoDecoder should decode local H.264 MP4");

        let mut collected = 0usize;
        let mut last_pts = -1_i64;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while collected < 16 && std::time::Instant::now() < deadline {
            if let Some(frame) = dec.pop_frame() {
                assert_eq!(frame.width, 128);
                assert_eq!(frame.height, 128);
                assert_eq!(frame.rgba.len(), 128 * 128 * 4);
                assert!(frame.rgba.iter().any(|&b| b != 0 && b != 255));
                assert!(frame.pts_ms > last_pts, "pts must be strictly monotonic");
                last_pts = frame.pts_ms;
                dec.recycle_buffer(frame.rgba);
                collected += 1;
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        drop(dec);
        let _ = std::fs::remove_file(&mp4_path);
        assert!(
            collected >= 16,
            "expected >=16 looped frames, got {collected}"
        );
    }

    #[test]
    fn mf_decoder_decodes_http_loopback_fragmented_mp4() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let Some(ffmpeg) = rl_media::video::find_ffmpeg_binary() else {
            return;
        };
        let unique = format!(
            "rl-mf-fmp4-{}-{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let mp4_path = std::env::temp_dir().join(unique);
        let gen_res = Command::new(&ffmpeg)
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=0.6:size=320x180:rate=24",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof",
            ])
            .arg(&mp4_path)
            .output();
        let Ok(out) = gen_res else {
            return;
        };
        if !out.status.success() || !mp4_path.is_file() {
            let _ = std::fs::remove_file(&mp4_path);
            return;
        }
        let payload = Arc::new(std::fs::read(&mp4_path).unwrap_or_default());
        let _ = std::fs::remove_file(&mp4_path);
        if payload.len() < 256 {
            return;
        }

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let _ = listener.set_nonblocking(true);
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let data_c = Arc::clone(&payload);
        let srv_thread = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let data = Arc::clone(&data_c);
                        std::thread::spawn(move || {
                            let _ = conn.set_nonblocking(false);
                            let mut reader = BufReader::new(conn.try_clone().unwrap());
                            let mut req_line = String::new();
                            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                                return;
                            }
                            let method = req_line.split_whitespace().next().unwrap_or("GET");
                            let mut range_hdr = None;
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                    break;
                                }
                                let t = line.trim();
                                if t.is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = t.split_once(':')
                                    && k.trim().eq_ignore_ascii_case("Range")
                                {
                                    range_hdr = Some(v.trim().to_string());
                                }
                            }
                            let total = data.len();
                            let (start, end, is_partial) = if let Some(s) =
                                range_hdr.as_deref().and_then(|r| r.strip_prefix("bytes="))
                            {
                                let (a, b) = s.split_once('-').unwrap_or(("0", ""));
                                let sv =
                                    a.parse::<usize>().unwrap_or(0).min(total.saturating_sub(1));
                                let ev = if b.is_empty() {
                                    total - 1
                                } else {
                                    b.parse::<usize>().unwrap_or(total - 1).min(total - 1)
                                };
                                (sv, ev.max(sv), true)
                            } else {
                                (0, total - 1, false)
                            };
                            let len = end - start + 1;
                            let status = if is_partial {
                                "206 Partial Content"
                            } else {
                                "200 OK"
                            };
                            let mut hdr = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {len}\r\nConnection: close\r\n"
                            );
                            if is_partial {
                                hdr.push_str(&format!(
                                    "Content-Range: bytes {start}-{end}/{total}\r\n"
                                ));
                            }
                            hdr.push_str("\r\n");
                            let _ = conn.write_all(hdr.as_bytes());
                            if method != "HEAD" {
                                let _ = conn.write_all(&data[start..=end]);
                            }
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });

        let url = format!("http://127.0.0.1:{port}/mv/test/0.mp4");
        let cfg = rl_media::video::VideoDecoderConfig {
            max_width: 320,
            max_height: 180,
            target_fps: 24,
            loop_playback: false,
            max_memory_bytes: 2 * 1024 * 1024,
            max_frames: 3,
            user_agent: None,
        };
        let t_start = std::time::Instant::now();
        let dec = WindowsMfVideoDecoder::start_with_options(&url, 0, 0, false, cfg)
            .expect("WindowsMfVideoDecoder should decode http loopback fMP4");
        assert!(
            t_start.elapsed() < Duration::from_millis(500),
            "start_with_options must not block waiting for HTTP open: {:?}",
            t_start.elapsed()
        );

        let mut collected = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while collected < 10 && std::time::Instant::now() < deadline {
            if let Some(frame) = dec.pop_frame() {
                assert_eq!(frame.width, 320);
                assert_eq!(frame.height, 180);
                assert!(frame.rgba.iter().any(|&b| b != 0 && b != 255));
                dec.recycle_buffer(frame.rgba);
                collected += 1;
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let t_drop = std::time::Instant::now();
        drop(dec);
        assert!(
            t_drop.elapsed() < Duration::from_millis(500),
            "drop must never block the UI thread: {:?}",
            t_drop.elapsed()
        );
        stop.store(true, Ordering::Relaxed);
        let _ = srv_thread.join();
        assert!(
            collected >= 10,
            "expected >=10 loopback fMP4 frames, got {collected}"
        );
    }

    #[test]
    fn clamp_display_aperture_crops_macroblock_padding_and_falls_back_to_native_dims() {
        assert_eq!(
            imp::clamp_display_aperture(544, 544, Some((0, 0, 540, 540)), None),
            (0, 0, 540, 540)
        );
        assert_eq!(
            imp::clamp_display_aperture(1920, 1088, None, Some((1920, 1080))),
            (0, 0, 1920, 1080)
        );
        // Out-of-bounds aperture falls back safely without panicking
        assert_eq!(
            imp::clamp_display_aperture(544, 544, Some((0, 0, 600, 600)), Some((540, 540))),
            (0, 0, 540, 540)
        );
        // Unrelated tiny native dims (>64px diff) won't falsely crop
        assert_eq!(
            imp::clamp_display_aperture(1280, 720, None, Some((320, 180))),
            (0, 0, 1280, 720)
        );
    }

    #[test]
    fn extract_cropped_bgra_region_excludes_right_and_bottom_green_padding() {
        // Coded 4x4 BGRX buffer: top-left 3x3 is pure red (B=0,G=0,R=255),
        // right column x=3 and bottom row y=3 are green macroblock padding (B=0,G=255,R=0).
        let mut buf = vec![0_u8; 4 * 4 * 4];
        for y in 0..4usize {
            for x in 0..4usize {
                let off = (y * 4 + x) * 4;
                if x < 3 && y < 3 {
                    buf[off + 2] = 255; // R
                } else {
                    buf[off + 1] = 255; // G padding
                }
            }
        }
        let mut out = vec![0_u8; 3 * 3 * 4];
        // SAFETY: `buf` is 4x4 packed BGRX (stride 16) and crop rect (0,0,3,3) is inside it.
        unsafe {
            imp::extract_cropped_bgra_region(buf.as_ptr(), 4, 4, 0, 0, 3, 3, 16, 3, 3, &mut out);
        }
        for px in out.chunks_exact(4) {
            assert_eq!(
                px,
                [255, 0, 0, 255],
                "green padding leaked into visible crop"
            );
        }
    }

    #[test]
    fn mf_decoder_decodes_non_mod16_h264_without_green_edge_bar() {
        let Some(ffmpeg) = rl_media::video::find_ffmpeg_binary() else {
            return;
        };
        let unique = format!(
            "rl-mf-540-{}-{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let mp4_path = std::env::temp_dir().join(unique);
        let gen_res = Command::new(&ffmpeg)
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=540x540:d=0.4:r=24",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&mp4_path)
            .output();
        let Ok(out) = gen_res else {
            return;
        };
        if !out.status.success() || !mp4_path.is_file() {
            let _ = std::fs::remove_file(&mp4_path);
            return;
        }
        let cfg = rl_media::video::VideoDecoderConfig {
            max_width: 512,
            max_height: 512,
            target_fps: 24,
            loop_playback: false,
            max_memory_bytes: 2 * 1024 * 1024,
            max_frames: 3,
            user_agent: None,
        };
        let dec = WindowsMfVideoDecoder::start(&mp4_path.to_string_lossy(), cfg)
            .expect("WindowsMfVideoDecoder should decode 540x540 H.264 MP4");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut checked = false;
        while std::time::Instant::now() < deadline {
            if let Some(frame) = dec.pop_frame() {
                let w = frame.width as usize;
                let h = frame.height as usize;
                // Check bottom-right border pixels: must be red, never green YUV=0 bar
                let right_px = &frame.rgba[(w - 1) * 4..w * 4];
                let bottom_px = &frame.rgba[((h - 1) * w + (w - 1)) * 4..((h - 1) * w + w) * 4];
                assert!(
                    right_px[0] > 180 && right_px[1] < 60,
                    "right edge green glitch detected: {right_px:?}"
                );
                assert!(
                    bottom_px[0] > 180 && bottom_px[1] < 60,
                    "bottom edge green glitch detected: {bottom_px:?}"
                );
                checked = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(dec);
        let _ = std::fs::remove_file(&mp4_path);
        assert!(checked, "did not receive decoded 540x540 frame");
    }

    #[test]
    fn mf_decoder_decodes_progressive_chunked_loopback_fmp4() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let Some(ffmpeg) = rl_media::video::find_ffmpeg_binary() else {
            return;
        };
        let unique = format!(
            "rl-mf-chunked-{}-{}.mp4",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let mp4_path = std::env::temp_dir().join(unique);
        let gen_res = Command::new(&ffmpeg)
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=0.7:size=320x180:rate=24",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof",
            ])
            .arg(&mp4_path)
            .output();
        let Ok(out) = gen_res else {
            return;
        };
        if !out.status.success() || !mp4_path.is_file() {
            let _ = std::fs::remove_file(&mp4_path);
            return;
        }
        let payload = Arc::new(std::fs::read(&mp4_path).unwrap_or_default());
        let _ = std::fs::remove_file(&mp4_path);
        if payload.len() < 256 {
            return;
        }

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let _ = listener.set_nonblocking(true);
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let data_c = Arc::clone(&payload);
        let srv_thread = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let data = Arc::clone(&data_c);
                        std::thread::spawn(move || {
                            let _ = conn.set_nonblocking(false);
                            let mut reader = BufReader::new(conn.try_clone().unwrap());
                            let mut req_line = String::new();
                            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                                return;
                            }
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                    break;
                                }
                                if line.trim().is_empty() {
                                    break;
                                }
                            }
                            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                            if conn.write_all(hdr.as_bytes()).is_err() {
                                return;
                            }
                            for chunk in data.chunks(16 * 1024) {
                                let ch_hdr = format!("{:x}\r\n", chunk.len());
                                if conn.write_all(ch_hdr.as_bytes()).is_err()
                                    || conn.write_all(chunk).is_err()
                                    || conn.write_all(b"\r\n").is_err()
                                {
                                    return;
                                }
                            }
                            let _ = conn.write_all(b"0\r\n\r\n");
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });

        let url = format!("http://127.0.0.1:{port}/mv/test/0.mp4?stream=1");
        let cfg = rl_media::video::VideoDecoderConfig {
            max_width: 320,
            max_height: 180,
            target_fps: 24,
            loop_playback: false,
            max_memory_bytes: 2 * 1024 * 1024,
            max_frames: 3,
            user_agent: None,
        };
        let t0 = std::time::Instant::now();
        let dec = WindowsMfVideoDecoder::start_with_options(&url, 0, 0, false, cfg)
            .expect("WindowsMfVideoDecoder should start chunked loopback stream");
        assert!(t0.elapsed() < Duration::from_millis(500));

        let mut collected = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while collected < 10 && std::time::Instant::now() < deadline {
            if let Some(frame) = dec.pop_frame() {
                assert_eq!(frame.width, 320);
                assert_eq!(frame.height, 180);
                assert!(frame.rgba.iter().any(|&b| b != 0 && b != 255));
                dec.recycle_buffer(frame.rgba);
                collected += 1;
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let t_drop = std::time::Instant::now();
        drop(dec);
        assert!(t_drop.elapsed() < Duration::from_millis(500));
        stop.store(true, Ordering::Relaxed);
        let _ = srv_thread.join();
        assert!(
            collected >= 10,
            "expected >=10 chunked loopback frames, got {collected}"
        );
    }

    #[test]
    fn mf_pts_tracker_recovers_from_mid_stream_timestamp_reset_without_freezing() {
        let mut tracker = imp::MfMvPtsTracker::new(12_000);
        // Normal monotonic fragment timestamps starting at 12,000ms
        assert_eq!(tracker.next_pts(12_000, 41), 12_000);
        assert_eq!(tracker.next_pts(12_042, 41), 12_042);
        assert_eq!(tracker.next_pts(15_000, 41), 15_000);
        // Suppose MF reconnects mid-stream and sample timestamps reset to 0ms / 42ms!
        let resumed0 = tracker.next_pts(0, 41);
        let resumed1 = tracker.next_pts(42, 41);
        assert_eq!(resumed0, 15_041);
        assert_eq!(resumed1, 15_083);
    }
}
