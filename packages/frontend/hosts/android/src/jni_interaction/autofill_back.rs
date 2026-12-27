//! API 26+ `AutofillManager` virtual structure and predictive back JNI exports.

use crate::autofill::{AutofillFieldKind, AutofillRect};
use crate::back_dispatch_mode;
use crate::jni_bridge::{
    JBoolean, JClass, JInt, JLong, JString, JniEnvPtr, new_jstring, read_jstring_utf8,
    with_host_mut, with_host_ref,
};

// --- API 26+ AutofillManager Virtual Structure Bridge ---

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeConfigureAutofillSdk(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    sdk_int: JInt,
) -> JBoolean {
    let sdk = u32::try_from(sdk_int).unwrap_or(0);
    with_host_mut(handle, |host| u8::from(host.autofill.set_sdk_int(sdk))).unwrap_or(0)
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeUpsertAutofillField(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    autofill_id: JInt,
    kind_code: JInt,
    left: JInt,
    top: JInt,
    right: JInt,
    bottom: JInt,
    masked: JBoolean,
    value_len: JInt,
) -> JBoolean {
    let Some(kind) = AutofillFieldKind::from_code(kind_code) else {
        return 0;
    };
    let len = usize::try_from(value_len).unwrap_or(0);
    let bounds = AutofillRect::normalized(left, top, right, bottom);
    with_host_mut(handle, |host| {
        u8::from(
            host.autofill
                .upsert_field(autofill_id, kind, bounds, masked != 0, len),
        )
    })
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeFocusAutofillField(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    autofill_id: JInt,
) -> JInt {
    let next = if autofill_id > 0 {
        Some(autofill_id)
    } else {
        None
    };
    with_host_mut(handle, |host| host.autofill.focus_field(next).len() as JInt).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeGetFocusedAutofillFieldId(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JInt {
    with_host_ref(handle, |host| host.autofill.focused_id().unwrap_or(0)).unwrap_or(0)
}

/// # Safety
/// `env` must be null or a valid `JNIEnv*`; `text` must be null or a valid `jstring`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeSetAutofillFieldText(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    autofill_id: JInt,
    text: JString,
) -> JBoolean {
    let Some(val) = (unsafe { read_jstring_utf8(env, text) }) else {
        return 0;
    };
    with_host_mut(handle, |host| {
        u8::from(host.autofill.set_field_text(autofill_id, &val))
    })
    .unwrap_or(0)
}

/// # Safety
/// `env` must be null or a valid `JNIEnv*`; `value` must be null or a valid `jstring`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeApplyAutofillValue(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    autofill_id: JInt,
    value: JString,
) -> JBoolean {
    let Some(text) = (unsafe { read_jstring_utf8(env, value) }) else {
        return 0;
    };
    with_host_mut(handle, |host| {
        u8::from(host.autofill.apply_autofill_value(autofill_id, &text))
    })
    .unwrap_or(0)
}

/// # Safety
/// `env` must be null or a valid `JNIEnv*`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeGetAutofillValue(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    autofill_id: JInt,
) -> JString {
    let value = with_host_ref(handle, |host| {
        host.autofill.filled_value(autofill_id).map(str::to_string)
    })
    .flatten();
    match value {
        Some(v) => unsafe { new_jstring(env, &v) },
        None => core::ptr::null_mut(),
    }
}

/// # Safety
/// `env` must be null or a valid `JNIEnv*`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeGetAutofillValueByKind(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    kind_code: JInt,
) -> JString {
    let Some(kind) = AutofillFieldKind::from_code(kind_code) else {
        return core::ptr::null_mut();
    };
    let value = with_host_ref(handle, |host| {
        host.autofill.filled_value_by_kind(kind).map(str::to_string)
    })
    .flatten();
    match value {
        Some(v) => unsafe { new_jstring(env, &v) },
        None => core::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCommitAutofill(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JBoolean {
    with_host_mut(handle, |host| u8::from(host.autofill.commit())).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCancelAutofill(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JBoolean {
    with_host_mut(handle, |host| u8::from(host.autofill.cancel())).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeClearAutofillFields(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) {
    let _ = with_host_mut(handle, |host| {
        host.autofill.clear_fields();
    });
}

/// # Safety
/// `env` must be null or a valid `JNIEnv*`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeGetAutofillStructureJson(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JString {
    let json =
        with_host_ref(handle, |host| host.autofill.virtual_structure_json()).unwrap_or_default();
    unsafe { new_jstring(env, &json) }
}

// --- Predictive Back API-Level Dispatch & Destination Navigation Stack ---

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeBackDispatchMode(
    _env: JniEnvPtr,
    _class: JClass,
    sdk_int: JInt,
) -> JInt {
    let sdk = u32::try_from(sdk_int).unwrap_or(0);
    back_dispatch_mode(sdk) as JInt
}

/// # Safety
/// `env` must be null or a valid `JNIEnv*`; `route` must be null or a valid `jstring`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativePushDestination(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    route: JString,
) -> JBoolean {
    let Some(route_str) = (unsafe { read_jstring_utf8(env, route) }) else {
        return 0;
    };
    with_host_mut(handle, |host| {
        u8::from(host.push_back_destination(route_str))
    })
    .unwrap_or(0)
}

/// # Safety
/// `env` must be null or a valid `JNIEnv*`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeGetCurrentDestination(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JString {
    let dest = with_host_ref(handle, |host| {
        host.current_back_destination().map(str::to_string)
    })
    .flatten();
    match dest {
        Some(route) => unsafe { new_jstring(env, &route) },
        None => core::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeSetBackStackDepth(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    depth: JInt,
) {
    let safe_depth = u32::try_from(depth).unwrap_or(0);
    let _ = with_host_mut(handle, |host| {
        host.set_back_stack_depth(safe_depth);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeGetBackStackDepth(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JInt {
    with_host_ref(handle, |host| {
        host.back_stack_depth().min(i32::MAX as u32) as JInt
    })
    .unwrap_or(0)
}
