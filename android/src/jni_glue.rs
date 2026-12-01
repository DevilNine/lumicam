//! Funções chamadas pelo shim Java (classe com.devilnine.lumicam.Native).
use crate::app;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jint, jstring};
use jni::JNIEnv;
use std::time::Duration;

fn jstr(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(|v| v.into()).unwrap_or_default()
}

fn out(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|j| j.into_raw()).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_devilnine_lumicam_Native_start(mut env: JNIEnv, _c: JClass, files: JString, name: JString) {
    android_logger::init_once(android_logger::Config::default().with_tag("Lumicam").with_max_level(log::LevelFilter::Info));
    std::panic::set_hook(Box::new(|p| log::error!("pânico: {p}")));
    let (f, n) = (jstr(&mut env, &files), jstr(&mut env, &name));
    app::start(&f, &n);
}

#[no_mangle]
pub extern "system" fn Java_com_devilnine_lumicam_Native_waitEvent(mut env: JNIEnv, _c: JClass, timeout_ms: jint) -> jstring {
    match app::get().and_then(|a| a.wait_event(Duration::from_millis(timeout_ms.max(0) as u64))) {
        Some(e) => out(&mut env, &e),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_devilnine_lumicam_Native_state(mut env: JNIEnv, _c: JClass) -> jstring {
    let s = app::get().map(|a| a.ui_json()).unwrap_or_else(|| "{}".into());
    out(&mut env, &s)
}

#[no_mangle]
pub extern "system" fn Java_com_devilnine_lumicam_Native_setPairing(_env: JNIEnv, _c: JClass, on: jboolean) {
    if let Some(a) = app::get() {
        a.set_pairing(on != 0);
    }
}

#[no_mangle]
pub extern "system" fn Java_com_devilnine_lumicam_Native_setBattery(_env: JNIEnv, _c: JClass, level: jint, temp10: jint, charging: jboolean, current_ma: jint) {
    if let Some(a) = app::get() {
        a.set_battery(level, temp10 as f32 / 10.0, charging != 0, current_ma);
    }
}

#[no_mangle]
pub extern "system" fn Java_com_devilnine_lumicam_Native_isStreaming(_env: JNIEnv, _c: JClass) -> jboolean {
    app::get().map(|a| a.streaming() as jboolean).unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn Java_com_devilnine_lumicam_Native_forgetAll(_env: JNIEnv, _c: JClass) {
    if let Some(a) = app::get() {
        a.forget_all();
    }
}
