package com.devilnine.lumicam;

import android.Manifest;
import android.animation.ObjectAnimator;
import android.animation.ValueAnimator;
import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.res.ColorStateList;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.provider.Settings;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import org.json.JSONObject;

/**
 * Tela do Lumicam no celular. Mesmo sistema visual da janela do PC:
 * Geist, ícones Phosphor, régua de 4/8/12/16/24/32, grafite neutro e uma cor de ação (limão).
 * A tela é só um painel de estado: quem manda é o PC. O que importa aqui é o código de pareamento,
 * se a câmera e o som estão no ar e o botão de apagar a tela para economizar bateria.
 */
public class MainActivity extends Activity {
    private static final int BG = 0xFF0C0C0E, SURFACE = 0xFF141417, RAISED = 0xFF202025, LINE = 0xFF26262B;
    private static final int TEXT = 0xFFEDEDEF, DIM = 0xFFA1A1AA, ACCENT = 0xFFC6F432, ON_ACCENT = 0xFF0C0C0E;
    private static final int OK = 0xFF3DDC97, WARN = 0xFFF5B841, ERR = 0xFFF2655A, LIVE = 0xFFFF453A;

    private final Handler ui = new Handler(Looper.getMainLooper());
    private Typeface regular, semi, mono;
    private TextView status, detail, code, ip, paired, error, howTo, camChip, audioChip;
    private ImageView heroIcon;
    private View dot, codeBlock, black, chips;
    private View bgButton;
    private ObjectAnimator pulse;
    private boolean blackOn, resumed;

    private int dp(float v) {
        return (int) TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v, getResources().getDisplayMetrics());
    }

    private GradientDrawable round(int color, float r) {
        GradientDrawable g = new GradientDrawable();
        g.setColor(color);
        g.setCornerRadius(dp(r));
        return g;
    }

    private TextView text(String s, float sp, int color, Typeface tf) {
        TextView t = new TextView(this);
        t.setText(s);
        t.setTextSize(sp);
        t.setTextColor(color);
        t.setTypeface(tf);
        t.setIncludeFontPadding(false);
        return t;
    }

    private ImageView icon(int res, int color, int sizeDp) {
        ImageView v = new ImageView(this);
        v.setImageResource(res);
        v.setImageTintList(ColorStateList.valueOf(color));
        v.setLayoutParams(new LinearLayout.LayoutParams(dp(sizeDp), dp(sizeDp)));
        return v;
    }

    private static final int FILLED = 0, TONAL = 1, OUTLINED = 2, DANGER = 3;

    /** Botão: ícone + texto centralizados juntos. Quatro papéis: principal, tonal, contorno e perigo (só texto). */
    private View button(String s, int iconRes, int kind, View.OnClickListener l) {
        int fg = kind == FILLED ? ON_ACCENT : kind == DANGER ? ERR : TEXT;
        TextView t = text(s, 16, fg, semi);
        if (iconRes != 0) {
            Drawable d = getDrawable(iconRes).mutate();
            d.setBounds(0, 0, dp(20), dp(20));
            d.setTint(fg);
            t.setCompoundDrawables(d, null, null, null);
            t.setCompoundDrawablePadding(dp(8));
        }
        t.setGravity(Gravity.CENTER_VERTICAL);
        FrameLayout b = new FrameLayout(this);
        b.addView(t, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.CENTER));
        int fill = kind == FILLED ? ACCENT : kind == TONAL ? RAISED : Color.TRANSPARENT;
        GradientDrawable bg = round(fill, 12);
        if (kind == OUTLINED) bg.setStroke(dp(1), LINE);
        b.setBackground(new RippleDrawable(ColorStateList.valueOf(kind == FILLED ? 0x33000000 : 0x22FFFFFF), bg, round(Color.WHITE, 12)));
        b.setClickable(true);
        b.setFocusable(true);
        b.setContentDescription(s);
        b.setOnClickListener(l);
        // aperto: escala 0,96 (resposta tátil sem exagero)
        b.setOnTouchListener((v, e) -> {
            if (e.getActionMasked() == android.view.MotionEvent.ACTION_DOWN) v.animate().scaleX(0.96f).scaleY(0.96f).setDuration(90).start();
            else if (e.getActionMasked() == android.view.MotionEvent.ACTION_UP || e.getActionMasked() == android.view.MotionEvent.ACTION_CANCEL)
                v.animate().scaleX(1f).scaleY(1f).setDuration(120).start();
            return false;
        });
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(kind == DANGER ? 48 : 52));
        lp.topMargin = dp(kind == DANGER ? 4 : 12);
        b.setLayoutParams(lp);
        return b;
    }

    /** Linha de informação: rótulo à esquerda, valor à direita, divisória fina embaixo. */
    private TextView infoRow(LinearLayout parent, String label, boolean divider) {
        LinearLayout r = new LinearLayout(this);
        r.setGravity(Gravity.CENTER_VERTICAL);
        r.setPadding(0, dp(16), 0, dp(16));
        TextView l = text(label, 16, DIM, regular);
        r.addView(l, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));
        TextView v = text("", 16, TEXT, mono);
        r.addView(v);
        parent.addView(r);
        if (divider) {
            View d = new View(this);
            d.setBackgroundColor(LINE);
            parent.addView(d, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, Math.max(1, dp(0.5f))));
        }
        return v;
    }

    /** Etiqueta de estado (câmera / som): ícone + texto, fundo que acende quando está no ar. */
    private TextView chip(int iconRes) {
        TextView c = text("", 14, DIM, semi);
        Drawable d = getDrawable(iconRes).mutate();
        d.setBounds(0, 0, dp(16), dp(16));
        c.setCompoundDrawables(d, null, null, null);
        c.setCompoundDrawablePadding(dp(6));
        c.setGravity(Gravity.CENTER_VERTICAL);
        c.setPadding(dp(12), dp(8), dp(14), dp(8));
        c.setBackground(round(RAISED, 99));
        return c;
    }

    private void setChip(TextView c, boolean on, String label) {
        c.setText(label);
        int col = on ? ON_ACCENT : DIM;
        c.setTextColor(col);
        c.getCompoundDrawables()[0].setTint(col);
        ((GradientDrawable) c.getBackground()).setColor(on ? ACCENT : RAISED);
    }

    /** Bloco com os cantos de enquadramento de um visor de câmera (a marca visual do app). */
    private static class Viewfinder extends LinearLayout {
        private final Paint p = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final float k, inset;

        Viewfinder(Context c, float density) {
            super(c);
            setOrientation(VERTICAL);
            setWillNotDraw(false);
            p.setStyle(Paint.Style.STROKE);
            p.setStrokeWidth(2 * density);
            p.setStrokeCap(Paint.Cap.ROUND);
            p.setColor(0x40FFFFFF);
            k = 18 * density;
            inset = 14 * density;
        }

        @Override protected void onDraw(Canvas c) {
            super.onDraw(c);
            float l = inset, t = inset, r = getWidth() - inset, b = getHeight() - inset;
            c.drawLine(l, t, l + k, t, p);
            c.drawLine(l, t, l, t + k, p);
            c.drawLine(r, t, r - k, t, p);
            c.drawLine(r, t, r, t + k, p);
            c.drawLine(l, b, l + k, b, p);
            c.drawLine(l, b, l, b - k, p);
            c.drawLine(r, b, r - k, b, p);
            c.drawLine(r, b, r, b - k, p);
        }
    }

    @Override protected void onCreate(Bundle b) {
        super.onCreate(b);
        regular = Typeface.createFromAsset(getAssets(), "fonts/Geist-400.ttf");
        semi = Typeface.createFromAsset(getAssets(), "fonts/Geist-600.ttf");
        mono = Typeface.createFromAsset(getAssets(), "fonts/GeistMono-500.ttf");
        getWindow().setStatusBarColor(BG);
        getWindow().setNavigationBarColor(BG);

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(BG);
        ScrollView sv = new ScrollView(this);
        sv.setClipToPadding(false);
        LinearLayout col = new LinearLayout(this);
        col.setOrientation(LinearLayout.VERTICAL);
        col.setPadding(dp(16), dp(16), dp(16), dp(24));
        sv.addView(col);
        root.addView(sv);
        // de ponta a ponta (Android 15): o conteúdo desvia das barras do sistema
        root.setOnApplyWindowInsetsListener((v, in) -> {
            android.graphics.Insets s = in.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            sv.setPadding(s.left, s.top, s.right, s.bottom);
            return in;
        });

        // cabeçalho: marca e modelo
        LinearLayout head = new LinearLayout(this);
        head.setGravity(Gravity.CENTER_VERTICAL);
        ImageView logo = new ImageView(this);
        logo.setImageResource(R.mipmap.ic_launcher);
        head.addView(logo, new LinearLayout.LayoutParams(dp(32), dp(32)));
        LinearLayout ht = new LinearLayout(this);
        ht.setOrientation(LinearLayout.VERTICAL);
        ht.setPadding(dp(12), 0, 0, 0);
        ht.addView(text("Lumicam", 20, TEXT, semi));
        TextView model = text(android.os.Build.MODEL, 14, DIM, regular);
        model.setPadding(0, dp(4), 0, 0);
        ht.addView(model);
        head.addView(ht);
        col.addView(head);

        // visor: ícone do estado, título, detalhe e as etiquetas de câmera e som
        Viewfinder vf = new Viewfinder(this, getResources().getDisplayMetrics().density);
        vf.setBackground(round(SURFACE, 20));
        vf.setPadding(dp(24), dp(32), dp(24), dp(28));
        vf.setGravity(Gravity.CENTER_HORIZONTAL);
        LinearLayout.LayoutParams vfl = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        vfl.topMargin = dp(24);
        FrameLayout heroWrap = new FrameLayout(this);
        GradientDrawable halo = new GradientDrawable();
        halo.setShape(GradientDrawable.OVAL);
        halo.setColor(0x24FFFFFF);
        heroWrap.setBackground(halo);
        heroIcon = new ImageView(this);
        heroIcon.setImageResource(R.drawable.ph_wifi_high);
        heroIcon.setImageTintList(ColorStateList.valueOf(WARN));
        heroWrap.addView(heroIcon, new FrameLayout.LayoutParams(dp(28), dp(28), Gravity.CENTER));
        vf.addView(heroWrap, new LinearLayout.LayoutParams(dp(56), dp(56)));
        LinearLayout row = new LinearLayout(this);
        row.setGravity(Gravity.CENTER);
        row.setPadding(0, dp(16), 0, 0);
        dot = new View(this);
        GradientDrawable d = new GradientDrawable();
        d.setShape(GradientDrawable.OVAL);
        d.setColor(WARN);
        dot.setBackground(d);
        LinearLayout.LayoutParams dl = new LinearLayout.LayoutParams(dp(8), dp(8));
        dl.rightMargin = dp(8);
        row.addView(dot, dl);
        status = text(Strings.get(this, "st_starting"), 24, TEXT, semi);
        row.addView(status);
        vf.addView(row);
        detail = text("", 16, DIM, regular);
        detail.setGravity(Gravity.CENTER);
        detail.setLineSpacing(dp(2), 1.0f);
        detail.setPadding(0, dp(8), 0, 0);
        vf.addView(detail);
        LinearLayout cr = new LinearLayout(this);
        cr.setGravity(Gravity.CENTER);
        cr.setPadding(0, dp(16), 0, 0);
        camChip = chip(R.drawable.ph_camera);
        audioChip = chip(R.drawable.ph_speaker_high);
        cr.addView(camChip);
        View gap = new View(this);
        cr.addView(gap, new LinearLayout.LayoutParams(dp(8), 1));
        cr.addView(audioChip);
        chips = cr;
        vf.addView(cr);
        error = text("", 14, ERR, regular);
        error.setGravity(Gravity.CENTER);
        error.setPadding(0, dp(12), 0, 0);
        error.setVisibility(View.GONE);
        vf.addView(error);
        col.addView(vf, vfl);
        pulse = ObjectAnimator.ofFloat(dot, "alpha", 1f, 0.3f);
        pulse.setDuration(900);
        pulse.setRepeatMode(ValueAnimator.REVERSE);
        pulse.setRepeatCount(ValueAnimator.INFINITE);

        // código de pareamento: aparece só quando o PC pede
        LinearLayout cc = new LinearLayout(this);
        cc.setOrientation(LinearLayout.VERTICAL);
        cc.setGravity(Gravity.CENTER_HORIZONTAL);
        GradientDrawable cbg = round(SURFACE, 20);
        cbg.setStroke(dp(1.5f), ACCENT);
        cc.setBackground(cbg);
        cc.setPadding(dp(24), dp(24), dp(24), dp(24));
        LinearLayout.LayoutParams ccl = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        ccl.topMargin = dp(12);
        cc.addView(text(Strings.get(this, "code_title"), 16, TEXT, semi));
        code = text("------", 48, TEXT, mono);
        code.setLetterSpacing(0.18f);
        code.setGravity(Gravity.CENTER);
        code.setPadding(0, dp(12), 0, dp(12));
        cc.addView(code);
        cc.addView(text(Strings.get(this, "code_hint"), 14, DIM, regular));
        codeBlock = cc;
        codeBlock.setVisibility(View.GONE);
        col.addView(cc, ccl);

        // informações: lista, não cartão
        LinearLayout info = new LinearLayout(this);
        info.setOrientation(LinearLayout.VERTICAL);
        LinearLayout.LayoutParams il = new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        il.topMargin = dp(8);
        paired = infoRow(info, Strings.get(this, "paired_pcs"), true);
        ip = infoRow(info, Strings.get(this, "ip"), false);
        col.addView(info, il);
        howTo = text(Strings.get(this, "how"), 14, DIM, regular);
        howTo.setLineSpacing(dp(3), 1.0f);
        howTo.setPadding(0, dp(4), 0, dp(8));
        col.addView(howTo);

        // uma ação principal; as outras pesam menos
        col.addView(button(Strings.get(this, "dark"), R.drawable.ph_moon, FILLED, v -> setBlack(true)));
        bgButton = button(Strings.get(this, "battery_opt"), R.drawable.ph_leaf, TONAL, v -> askBattery());
        col.addView(bgButton);
        col.addView(button(Strings.get(this, "quit"), R.drawable.ph_power, OUTLINED, v -> CamService.shutdown(this)));
        col.addView(button(Strings.get(this, "forget"), R.drawable.ph_trash, DANGER, v -> confirmForget()));

        // rodapé: segurança e versão
        LinearLayout sec = new LinearLayout(this);
        sec.setGravity(Gravity.CENTER);
        sec.setPadding(0, dp(24), 0, 0);
        sec.addView(icon(R.drawable.ph_shield_check, DIM, 16));
        TextView st = text(Strings.get(this, "secure"), 12, DIM, regular);
        st.setPadding(dp(6), 0, 0, 0);
        sec.addView(st);
        col.addView(sec);
        String ver = "";
        try {
            ver = getPackageManager().getPackageInfo(getPackageName(), 0).versionName;
        } catch (Exception ignored) {
        }
        TextView foot = text(Strings.f(this, "footer", ver), 12, DIM, regular);
        foot.setGravity(Gravity.CENTER);
        foot.setPadding(0, dp(8), 0, 0);
        col.addView(foot);

        // tela preta: brilho mínimo, toque para voltar
        FrameLayout bl = new FrameLayout(this);
        bl.setBackgroundColor(Color.BLACK);
        // bem escuro de propósito (OLED quase apagado), mas legível de perto
        TextView hint = text(Strings.get(this, "dark_hint"), 14, 0xFF3A3A3A, regular);
        FrameLayout.LayoutParams hl = new FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
        hl.bottomMargin = dp(48);
        bl.addView(hint, hl);
        bl.setOnClickListener(v -> setBlack(false));
        bl.setVisibility(View.GONE);
        black = bl;
        root.addView(bl, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        setContentView(root);
        root.setAlpha(0f);
        root.animate().alpha(1f).setDuration(180).start();
        ensureService();
    }

    private void ensureService() {
        java.util.ArrayList<String> need = new java.util.ArrayList<>();
        if (checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) need.add(Manifest.permission.CAMERA);
        if (android.os.Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED)
            need.add(Manifest.permission.POST_NOTIFICATIONS);
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            startForegroundService(new Intent(this, CamService.class));
        }
        if (!need.isEmpty()) requestPermissions(need.toArray(new String[0]), 1);
    }

    @Override public void onRequestPermissionsResult(int rc, String[] p, int[] r) {
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            startForegroundService(new Intent(this, CamService.class));
        } else {
            status.setText(Strings.get(this, "st_no_perm"));
        }
    }

    /** Esquecer apaga a confiança em todos os PCs: pede confirmação antes. */
    private void confirmForget() {
        new android.app.AlertDialog.Builder(this, android.R.style.Theme_DeviceDefault_Dialog_Alert)
                .setTitle(Strings.get(this, "forget_q"))
                .setMessage(Strings.get(this, "forget_d"))
                .setPositiveButton(Strings.get(this, "forget_yes"), (dd, w) -> Native.forgetAll())
                .setNegativeButton(Strings.get(this, "keep"), null)
                .show();
    }

    private void askBattery() {
        PowerManager pm = getSystemService(PowerManager.class);
        if (!pm.isIgnoringBatteryOptimizations(getPackageName())) {
            startActivity(new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:" + getPackageName())));
        }
    }

    private void setBlack(boolean on) {
        blackOn = on;
        WindowManager.LayoutParams lp = getWindow().getAttributes();
        lp.screenBrightness = on ? 0.0f : WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE;
        getWindow().setAttributes(lp);
        if (on) getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        else getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        if (on) {
            black.setAlpha(0f);
            black.setVisibility(View.VISIBLE);
            black.animate().alpha(1f).setDuration(220).start();
        } else {
            black.animate().alpha(0f).setDuration(180).withEndAction(() -> black.setVisibility(View.GONE)).start();
        }
    }

    private final Runnable tick = new Runnable() {
        @Override public void run() {
            refresh();
            if (resumed) ui.postDelayed(this, blackOn ? 2000 : 500);
        }
    };

    private void setPulse(boolean on) {
        if (on && !pulse.isStarted()) pulse.start();
        else if (!on && pulse.isStarted()) {
            pulse.cancel();
            dot.setAlpha(1f);
        }
    }

    private void refresh() {
        if (!CamService.running) return;
        Native.setPairing(resumed);
        try {
            JSONObject s = new JSONObject(Native.state());
            boolean conn = s.optBoolean("connected"), str = s.optBoolean("streaming"), aud = s.optBoolean("audio"), eco = s.optBoolean("audio_eco");
            String pc = s.optString("pc");
            int color;
            int heroRes;
            if (str || aud) {
                status.setText(Strings.get(this, str ? "st_live" : "st_audio"));
                String det = Strings.f(this, "to_pc", pc);
                if (str) det = s.optString("info") + "\n" + det;
                detail.setText(det);
                color = str ? LIVE : OK;
                heroRes = str ? R.drawable.ph_camera : R.drawable.ph_speaker_high;
            } else if (conn) {
                status.setText(Strings.get(this, "st_connected"));
                detail.setText(Strings.f(this, "st_idle_d", pc));
                color = OK;
                heroRes = R.drawable.ph_desktop;
            } else {
                status.setText(Strings.get(this, "st_waiting"));
                detail.setText(Strings.get(this, "st_waiting_d"));
                color = WARN;
                heroRes = R.drawable.ph_wifi_high;
            }
            setPulse(!conn || str);
            ((GradientDrawable) dot.getBackground()).setColor(color);
            heroIcon.setImageResource(heroRes);
            heroIcon.setImageTintList(ColorStateList.valueOf(color));
            chips.setVisibility(conn ? View.VISIBLE : View.GONE);
            setChip(camChip, str, Strings.get(this, "chip_cam"));
            setChip(audioChip, aud, Strings.get(this, aud && eco ? "chip_eco" : "chip_audio"));
            String err = Strings.err(this, s.optString("error"));
            error.setVisibility(err.isEmpty() ? View.GONE : View.VISIBLE);
            error.setText(err);
            String c = s.isNull("pair_code") ? null : s.optString("pair_code", null);
            if (c != null && !c.isEmpty()) {
                if (codeBlock.getVisibility() != View.VISIBLE) {
                    if (blackOn) setBlack(false);
                    codeBlock.setVisibility(View.VISIBLE);
                    codeBlock.setAlpha(0f);
                    codeBlock.setTranslationY(dp(8));
                    codeBlock.animate().alpha(1f).translationY(0).setDuration(200).start();
                }
                code.setText(c);
            } else {
                codeBlock.setVisibility(View.GONE);
            }
            ip.setText(s.optString("ip"));
            int n = s.optInt("paired");
            paired.setText(n == 0 ? Strings.get(this, "none") : String.valueOf(n));
            howTo.setVisibility(n == 0 ? View.VISIBLE : View.GONE);
            PowerManager pm = getSystemService(PowerManager.class);
            bgButton.setVisibility(pm.isIgnoringBatteryOptimizations(getPackageName()) ? View.GONE : View.VISIBLE);
        } catch (Exception ignored) {
        }
    }

    @Override protected void onResume() {
        super.onResume();
        resumed = true;
        if (CamService.running) Native.setPairing(true);
        ui.post(tick);
    }

    @Override protected void onPause() {
        resumed = false;
        if (CamService.running) Native.setPairing(false);
        ui.removeCallbacks(tick);
        super.onPause();
    }

    @Override public void onBackPressed() {
        if (blackOn) setBlack(false);
        else moveTaskToBack(true);
    }
}
