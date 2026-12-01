package com.devilnine.lumicam;

import android.content.Context;

import java.util.HashMap;
import java.util.Locale;

/** Textos em português e inglês, escolhidos pelo idioma do aparelho (sem res/values, o build não usa Gradle). */
final class Strings {
    private static final HashMap<String, String[]> M = new HashMap<>();

    private static void s(String k, String pt, String en) {
        M.put(k, new String[]{pt, en});
    }

    static {
        s("app_name", "Lumicam", "Lumicam");
        s("turn_off", "Desligar", "Turn off");
        s("notif_waiting", "Esperando o PC", "Waiting for the PC");
        s("notif_connected", "Conectado ao PC", "Connected to the PC");
        s("notif_cam", "Câmera no ar", "Camera live");
        s("notif_audio", "Tocando o som do PC", "Playing PC sound");
        s("notif_cam_audio", "Câmera no ar e tocando o som do PC", "Camera live and playing PC sound");
        s("st_starting", "Iniciando…", "Starting…");
        s("st_waiting", "Esperando o PC", "Waiting for the PC");
        s("st_waiting_d", "Abra o Lumicam no PC, na mesma rede Wi-Fi. Ele acha este celular sozinho.", "Open Lumicam on your PC, on the same Wi-Fi. It finds this phone by itself.");
        s("st_connected", "Conectado", "Connected");
        s("st_idle_d", "%s\ncâmera e som desligados pelo PC", "%s\ncamera and sound off from the PC");
        s("st_live", "No ar", "Live");
        s("st_audio", "Tocando o som do PC", "Playing PC sound");
        s("st_no_perm", "Sem permissão de câmera", "No camera permission");
        s("chip_cam", "Câmera", "Camera");
        s("chip_audio", "Som", "Sound");
        s("chip_eco", "Som · economia", "Sound · saver");
        s("to_pc", "para %s", "to %s");
        s("code_title", "Código de pareamento", "Pairing code");
        s("code_hint", "Digite este código no Lumicam do PC.", "Type this code into Lumicam on your PC.");
        s("paired_pcs", "PCs pareados", "Paired PCs");
        s("none", "nenhum", "none");
        s("ip", "IP na rede", "Network IP");
        s("how", "Para parear: com este app aberto, clique em Parear no Lumicam do PC e digite o código que aparecer aqui.", "To pair: keep this app open, click Pair in Lumicam on your PC and type the code shown here.");
        s("dark", "Apagar a tela", "Turn screen dark");
        s("dark_hint", "Transmitindo. Toque para voltar.", "Streaming. Tap to come back.");
        s("battery_opt", "Permitir com a tela desligada", "Allow with the screen off");
        s("quit", "Desligar e sair", "Turn off and quit");
        s("forget", "Esquecer PCs pareados", "Forget paired PCs");
        s("forget_q", "Esquecer todos os PCs?", "Forget all PCs?");
        s("forget_d", "Nenhum PC vai conseguir usar a câmera até parear de novo com um código novo.", "No PC can use the camera until it pairs again with a new code.");
        s("forget_yes", "Esquecer PCs", "Forget PCs");
        s("keep", "Manter", "Keep");
        s("footer", "Lumicam %s · livre e de código aberto", "Lumicam %s · free and open source");
        s("secure", "Cifrado de ponta a ponta · nada passa pela internet", "End-to-end encrypted · nothing goes through the internet");
        s("err.camera_lost", "A câmera parou (outro app usou a câmera?).", "The camera stopped (did another app take it?).");
        s("err.camera_open", "Não consegui abrir a câmera.", "Couldn't open the camera.");
        s("err.audio_open", "Não consegui abrir a saída de som.", "Couldn't open the audio output.");
    }

    private static boolean pt() {
        return "pt".equals(Locale.getDefault().getLanguage());
    }

    static String get(Context c, String k) {
        String[] v = M.get(k);
        if (v == null) return k;
        return pt() ? v[0] : v[1];
    }

    static String f(Context c, String k, Object... a) {
        return String.format(Locale.getDefault(), get(c, k), a);
    }

    /** "err.chave: detalhe" vira o texto traduzido (o detalhe técnico fica entre parênteses). */
    static String err(Context c, String e) {
        if (e == null || e.isEmpty()) return "";
        if (!e.startsWith("err.")) return e;
        int i = e.indexOf(':');
        String k = i > 0 ? e.substring(0, i) : e;
        String d = i > 0 ? e.substring(i + 1).trim() : "";
        return d.isEmpty() ? get(c, k) : get(c, k) + " (" + d + ")";
    }

    private Strings() {}
}
