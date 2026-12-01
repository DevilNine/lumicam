package com.devilnine.lumicam;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ServiceInfo;
import android.net.wifi.WifiManager;
import android.os.BatteryManager;
import android.os.Build;
import android.os.IBinder;
import android.os.PowerManager;

/**
 * Serviço em primeiro plano: mantém o servidor Rust vivo com a tela desligada e segura o
 * processador e o Wi-Fi acordados SÓ enquanto a câmera está transmitindo.
 */
public class CamService extends Service {
    static final String STOP = "com.devilnine.lumicam.STOP";
    static volatile boolean running;
    private static final String CH = "webcam";
    private PowerManager.WakeLock cpu;
    private WifiManager.WifiLock wifi;
    private volatile boolean stop;
    private String text = "";

    @Override public void onCreate() {
        super.onCreate();
        running = true;
        NotificationManager nm = getSystemService(NotificationManager.class);
        text = Strings.get(this, "notif_waiting");
        NotificationChannel ch = new NotificationChannel(CH, Strings.get(this, "app_name"), NotificationManager.IMPORTANCE_LOW);
        ch.setShowBadge(false);
        nm.createNotificationChannel(ch);
        startForeground(1, build(text), ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA | ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK);
        Native.start(getFilesDir().getAbsolutePath(), Build.MODEL);
        battery();
        Thread t = new Thread(this::loop, "eventos");
        t.setDaemon(true);
        t.start();
    }

    private void loop() {
        while (!stop) {
            // parado: acorda a cada 20 s; transmitindo: 5 s (a bateria aparece ao vivo no PC)
            String e = Native.waitEvent(cam || audio ? 5000 : 20000);
            battery();
            if (e == null) continue;
            switch (e) {
                case "streaming_on": cam = true; break;
                case "streaming_off": cam = false; break;
                case "audio_on_eco": audio = true; audioEco = true; break;
                case "audio_on_low": audio = true; audioEco = false; break;
                case "audio_off": audio = false; break;
                case "disconnected": cam = false; audio = false; break;
                default: break;
            }
            locks();
            boolean conn = connectedNow(e);
            show(Strings.get(this, cam && audio ? "notif_cam_audio" : cam ? "notif_cam" : audio ? "notif_audio"
                    : conn ? "notif_connected" : "notif_waiting"));
        }
    }

    private void battery() {
        Intent b = registerReceiver(null, new IntentFilter(Intent.ACTION_BATTERY_CHANGED));
        if (b == null) return;
        int level = b.getIntExtra(BatteryManager.EXTRA_LEVEL, -1);
        int scale = b.getIntExtra(BatteryManager.EXTRA_SCALE, 100);
        int temp = b.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 0);
        boolean chg = b.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0;
        BatteryManager bm = getSystemService(BatteryManager.class);
        int ua = bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CURRENT_NOW);
        int ma = (ua == Integer.MIN_VALUE) ? 0 : Math.abs(ua) / 1000;
        Native.setBattery(scale > 0 ? level * 100 / scale : level, temp, chg, chg ? -ma : ma);
    }

    private volatile boolean cam, audio, audioEco, connected;

    private boolean connectedNow(String e) {
        if ("connected".equals(e)) connected = true;
        if ("disconnected".equals(e)) connected = false;
        return connected;
    }

    /**
     * Processador acordado enquanto a câmera ou o som estiverem ligados. A trava de Wi-Fi de
     * baixa latência só com a câmera ou com o som em modo baixa latência: no modo economia o
     * Wi-Fi pode cochilar entre os pacotes (o buffer de ~300 ms do som cobre o cochilo).
     */
    private synchronized void locks() {
        boolean wantCpu = cam || audio;
        boolean wantWifi = cam || (audio && !audioEco);
        if (wantCpu && cpu == null) {
            PowerManager pm = getSystemService(PowerManager.class);
            cpu = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Lumicam:stream");
            cpu.setReferenceCounted(false);
            cpu.acquire();
        } else if (!wantCpu && cpu != null) { cpu.release(); cpu = null; }
        if (wantWifi && wifi == null) {
            WifiManager wm = (WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE);
            wifi = wm.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "Lumicam:stream");
            wifi.setReferenceCounted(false);
            wifi.acquire();
        } else if (!wantWifi && wifi != null) { wifi.release(); wifi = null; }
    }

    private void show(String t) {
        text = t;
        getSystemService(NotificationManager.class).notify(1, build(t));
    }

    private Notification build(String t) {
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        PendingIntent off = PendingIntent.getService(this, 1, new Intent(this, CamService.class).setAction(STOP),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        return new Notification.Builder(this, CH)
                .setSmallIcon(R.drawable.ic_stat)
                .setContentTitle(Strings.get(this, "app_name"))
                .setContentText(t)
                .setOngoing(true)
                .setContentIntent(open)
                .addAction(new Notification.Action.Builder(null, Strings.get(this, "turn_off"), off).build())
                .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
                .build();
    }

    @Override public int onStartCommand(Intent i, int flags, int id) {
        if (i != null && STOP.equals(i.getAction())) {
            shutdown(this);
            return START_NOT_STICKY;
        }
        return START_STICKY;
    }

    /** Desligar de verdade: o processo inteiro sai (câmera, rede e travas soltas na hora). */
    static void shutdown(Context c) {
        c.stopService(new Intent(c, CamService.class));
        android.os.Process.killProcess(android.os.Process.myPid());
    }

    @Override public void onDestroy() {
        stop = true;
        cam = false;
        audio = false;
        locks();
        running = false;
        super.onDestroy();
    }

    @Override public IBinder onBind(Intent i) { return null; }
}
