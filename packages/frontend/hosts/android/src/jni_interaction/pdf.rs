//! Native `PdfRenderer` validation, cache key, and zero-heap ARGB8888-to-RGBA8 JNI exports.

use core::ffi::c_void;

use crate::jni_bridge::{
    JBoolean, JClass, JInt, JSize, JString, JniEnvPtr, new_jstring, read_jstring_utf8,
};
use crate::pdf::{
    convert_argb8888_i32_chunk_to_rgba8_slice, pdf_page_cache_key, validate_pdf_dimensions,
    validate_pdf_page_request,
};

use super::{
    ExceptionCheckFn, GetArrayLengthFn, GetIntArrayRegionFn, JByteArray, JIntArray,
    JNI_EXCEPTION_CHECK_INDEX, JNI_GET_ARRAY_LENGTH_INDEX, JNI_GET_INT_ARRAY_REGION_INDEX,
    JNI_NEW_BYTE_ARRAY_INDEX, JNI_SET_BYTE_ARRAY_REGION_INDEX, NewByteArrayFn,
    PDF_STREAM_CHUNK_PIXELS, SetByteArrayRegionFn,
};

// --- Native PdfRenderer Validation, Cache Key & Zero-Heap Streaming ARGB_8888 -> RGBA8 ---

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeValidatePdfPageRequest(
    _env: JniEnvPtr,
    _class: JClass,
    page_index: JInt,
    page_count: JInt,
    width_px: JInt,
    height_px: JInt,
) -> JBoolean {
    let (Ok(idx), Ok(count), Ok(w), Ok(h)) = (
        u32::try_from(page_index),
        u32::try_from(page_count),
        u32::try_from(width_px),
        u32::try_from(height_px),
    ) else {
        return 0;
    };
    u8::from(validate_pdf_page_request(idx, count, w, h).is_ok())
}

/// # Safety
/// `env` must be null or a valid `JNIEnv*`; `doc_id` must be null or a valid `jstring`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativePdfPageCacheKey(
    env: JniEnvPtr,
    _class: JClass,
    doc_id: JString,
    page_index: JInt,
    width_px: JInt,
    height_px: JInt,
    dpi_bucket: JInt,
) -> JString {
    let doc = unsafe { read_jstring_utf8(env, doc_id) }.unwrap_or_default();
    let idx = page_index.max(0) as u32;
    let w = width_px.max(0) as u32;
    let h = height_px.max(0) as u32;
    let dpi = dpi_bucket.max(72) as u32;
    let key = pdf_page_cache_key(&doc, idx, w, h, dpi);
    unsafe { new_jstring(env, &key) }
}

/// Converts a JNI `jintArray` (`ARGB_8888`) directly into a freshly allocated
/// Java `jbyteArray` (`RGBA8`) using stack-only 4096-pixel chunk buffers (0 B
/// Rust heap allocation) and checking `ExceptionCheck` after every JNI call.
///
/// # Safety
/// `env` must be null or a valid `JNIEnv*`; `argb_pixels` must be null or a valid `jintArray`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativePdfConvertArgbToRgba(
    env: JniEnvPtr,
    _class: JClass,
    argb_pixels: JIntArray,
    width_px: JInt,
    height_px: JInt,
) -> JByteArray {
    if env.is_null() || argb_pixels.is_null() {
        return core::ptr::null_mut();
    }
    let (Ok(w), Ok(h)) = (u32::try_from(width_px), u32::try_from(height_px)) else {
        return core::ptr::null_mut();
    };
    let Ok(expected_pixels) = validate_pdf_dimensions(w, h) else {
        return core::ptr::null_mut();
    };
    let Ok(expected_jlen) = JSize::try_from(expected_pixels) else {
        return core::ptr::null_mut();
    };
    let Some(total_rgba_bytes_usize) = expected_pixels.checked_mul(4) else {
        return core::ptr::null_mut();
    };
    let Ok(total_rgba_bytes) = JSize::try_from(total_rgba_bytes_usize) else {
        return core::ptr::null_mut();
    };

    let vtable = unsafe { *(env as *const *const *const c_void) };
    if vtable.is_null() {
        return core::ptr::null_mut();
    }
    let get_len_ptr = unsafe { *vtable.add(JNI_GET_ARRAY_LENGTH_INDEX) };
    let new_arr_ptr = unsafe { *vtable.add(JNI_NEW_BYTE_ARRAY_INDEX) };
    let get_region_ptr = unsafe { *vtable.add(JNI_GET_INT_ARRAY_REGION_INDEX) };
    let set_region_ptr = unsafe { *vtable.add(JNI_SET_BYTE_ARRAY_REGION_INDEX) };
    let exc_check_ptr = unsafe { *vtable.add(JNI_EXCEPTION_CHECK_INDEX) };
    if get_len_ptr.is_null()
        || new_arr_ptr.is_null()
        || get_region_ptr.is_null()
        || set_region_ptr.is_null()
        || exc_check_ptr.is_null()
    {
        return core::ptr::null_mut();
    }
    let get_len: GetArrayLengthFn = unsafe { core::mem::transmute(get_len_ptr) };
    let new_arr: NewByteArrayFn = unsafe { core::mem::transmute(new_arr_ptr) };
    let get_region: GetIntArrayRegionFn = unsafe { core::mem::transmute(get_region_ptr) };
    let set_region: SetByteArrayRegionFn = unsafe { core::mem::transmute(set_region_ptr) };
    let exc_check: ExceptionCheckFn = unsafe { core::mem::transmute(exc_check_ptr) };

    if unsafe { exc_check(env) } != 0 {
        return core::ptr::null_mut();
    }
    let actual_len = unsafe { get_len(env, argb_pixels) };
    if unsafe { exc_check(env) } != 0 || actual_len != expected_jlen {
        return core::ptr::null_mut();
    }

    let out_arr = unsafe { new_arr(env, total_rgba_bytes) };
    if out_arr.is_null() || unsafe { exc_check(env) } != 0 {
        return core::ptr::null_mut();
    }

    let mut argb_chunk = [0_i32; PDF_STREAM_CHUNK_PIXELS];
    let mut rgba_chunk = [0_u8; PDF_STREAM_CHUNK_PIXELS * 4];
    let mut offset = 0usize;
    while offset < expected_pixels {
        let count = (expected_pixels - offset).min(PDF_STREAM_CHUNK_PIXELS);
        unsafe {
            get_region(
                env,
                argb_pixels,
                offset as JSize,
                count as JSize,
                argb_chunk.as_mut_ptr(),
            );
        }
        if unsafe { exc_check(env) } != 0 {
            return core::ptr::null_mut();
        }
        convert_argb8888_i32_chunk_to_rgba8_slice(
            &argb_chunk[..count],
            &mut rgba_chunk[..count * 4],
        );
        unsafe {
            set_region(
                env,
                out_arr,
                (offset * 4) as JSize,
                (count * 4) as JSize,
                rgba_chunk.as_ptr() as *const i8,
            );
        }
        if unsafe { exc_check(env) } != 0 {
            return core::ptr::null_mut();
        }
        offset += count;
    }
    out_arr
}
