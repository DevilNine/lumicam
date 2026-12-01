package com.devilnine.lumicam;

/** Ponte para a biblioteca Rust (liblumicam.so). Toda a lógica está lá. */
final class Native {
    static { System.loadLibrary("lumicam"); }

    static native void start(String filesDir, String deviceName);
    /** Próximo evento (streaming_on, streaming_off, connected, disconnected, pair_code, paired...) ou null. */
    static native String waitEvent(int timeoutMs);
    /** Estado para a tela, em JSON. */
    static native String state();
    static native void setPairing(boolean on);
    static native void setBattery(int level, int temp10, boolean charging, int currentMa);
    static native boolean isStreaming();
    static native void forgetAll();

    private Native() {}
}
