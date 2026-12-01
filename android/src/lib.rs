//! Núcleo do app Android "Lumicam" (biblioteca nativa carregada pelo shim Java).
//! Só compila de verdade para Android; no Windows vira uma biblioteca vazia.
#![allow(clippy::missing_safety_doc)]

#[cfg(target_os = "android")]
mod app;
#[cfg(target_os = "android")]
mod audio;
#[cfg(target_os = "android")]
mod camera;
#[cfg(target_os = "android")]
mod jni_glue;
#[cfg(target_os = "android")]
mod store;
