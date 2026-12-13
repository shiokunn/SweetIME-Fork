package io.github.sweetime;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.os.Bundle;
import android.view.MotionEvent;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

/**
 * Lets the user choose which part of the background image appears behind
 * the keyboard: the image stays fixed and a rectangular frame is dragged
 * (move) and resized (corners) over it, with the area outside the frame
 * dimmed. The chosen rectangle is saved as permille fractions
 * (Prefs.BG_CROP_*) and applied by Theme when the image is decoded.
 */
public final class BgCropActivity extends Activity {
    private Theme theme;
    private CropView cropView;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        theme = Theme.of(this);
        String path = Prefs.text(this, Prefs.BG_IMAGE, "");
        Bitmap bitmap = decodeDownscaled(path);
        if (bitmap == null) {
            finish();
            return;
        }

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(theme.background);

        TextView title = new TextView(this);
        title.setText("切り抜く範囲を選んでください（枠をドラッグで移動、四隅をドラッグで大きさ変更）");
        title.setTextColor(theme.text);
        title.setTextSize(16);
        title.setPadding(dp(16), dp(16), dp(16), dp(12));
        root.addView(title);

        cropView = new CropView(bitmap);
        root.addView(cropView, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, 0, 1));

        LinearLayout buttons = new LinearLayout(this);
        buttons.setPadding(dp(16), dp(12), dp(16), dp(16));
        Button cancel = new Button(this);
        cancel.setText("キャンセル");
        cancel.setOnClickListener(v -> finish());
        LinearLayout.LayoutParams cancelLp = new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1);
        cancelLp.rightMargin = dp(8);
        buttons.addView(cancel, cancelLp);
        Button ok = new Button(this);
        ok.setText("決定");
        ok.setOnClickListener(v -> {
            int[] crop = cropView.cropPermille();
            Prefs.putNumber(this, Prefs.BG_CROP_L, crop[0]);
            Prefs.putNumber(this, Prefs.BG_CROP_T, crop[1]);
            Prefs.putNumber(this, Prefs.BG_CROP_R, crop[2]);
            Prefs.putNumber(this, Prefs.BG_CROP_B, crop[3]);
            Toast.makeText(this, "切り抜き範囲を設定しました。キーボードを開くと反映されます。", Toast.LENGTH_SHORT).show();
            finish();
        });
        buttons.addView(ok, new LinearLayout.LayoutParams(0,
                LinearLayout.LayoutParams.WRAP_CONTENT, 1));
        root.addView(buttons);
        // Edge-to-edge: keep the title and buttons clear of the system bars
        // (on-device the buttons sat under the navigation bar).
        root.setOnApplyWindowInsetsListener((v, insets) -> {
            int top = 0;
            int bottom = 0;
            if (android.os.Build.VERSION.SDK_INT >= 30) {
                top = insets.getInsets(android.view.WindowInsets.Type.statusBars()).top;
                bottom = insets.getInsets(android.view.WindowInsets.Type.navigationBars()).bottom;
            } else {
                top = insets.getSystemWindowInsetTop();
                bottom = insets.getSystemWindowInsetBottom();
            }
            v.setPadding(0, top, 0, bottom);
            return insets;
        });
        setContentView(root);
    }

    private int dp(int v) {
        return Math.round(v * getResources().getDisplayMetrics().density);
    }

    /** Decodes the image downscaled to at most ~1600px on its longest side. */
    private static Bitmap decodeDownscaled(String path) {
        if (path == null || path.isEmpty()) return null;
        try {
            BitmapFactory.Options bounds = new BitmapFactory.Options();
            bounds.inJustDecodeBounds = true;
            BitmapFactory.decodeFile(path, bounds);
            if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null;
            int sample = 1;
            while (Math.max(bounds.outWidth, bounds.outHeight) / (sample * 2) >= 1600) {
                sample *= 2;
            }
            BitmapFactory.Options opts = new BitmapFactory.Options();
            opts.inSampleSize = sample;
            return BitmapFactory.decodeFile(path, opts);
        } catch (RuntimeException ignored) {
            return null;
        }
    }

    /**
     * Fixed image with a draggable/resizable crop frame over it. The frame
     * is stored as fractions (0..1) of the source image so it survives
     * view resizing; touches are converted through the contain-fit
     * display rectangle.
     */
    private final class CropView extends View {
        private static final float MIN_FRAC = 0.06f;
        /** Initial frame aspect (keyboard windows are wide and short). */
        private static final float FRAME_ASPECT = 1.6f;

        private enum Mode { NONE, MOVE, TL, TR, BL, BR }

        private final Bitmap bitmap;
        private final Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
        private final Paint dimPaint = new Paint();
        private final Paint borderPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint handlePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        // Crop frame as fractions of the source image.
        private float cl;
        private float ct;
        private float cr;
        private float cb;
        private boolean initialized;
        private Mode mode = Mode.NONE;
        private float grabDx;
        private float grabDy;

        CropView(Bitmap bitmap) {
            super(BgCropActivity.this);
            this.bitmap = bitmap;
            dimPaint.setColor(0xA6000000);
            borderPaint.setStyle(Paint.Style.STROKE);
            borderPaint.setStrokeWidth(dp(2));
            borderPaint.setColor(0xFFFFFFFF);
            handlePaint.setStyle(Paint.Style.STROKE);
            handlePaint.setStrokeWidth(dp(3));
            handlePaint.setColor(theme.accent);
        }

        // Display rectangle of the contain-fitted image.
        private float dispScale() {
            return Math.min(getWidth() / (float) bitmap.getWidth(),
                    getHeight() / (float) bitmap.getHeight());
        }

        private float dispX() {
            return (getWidth() - bitmap.getWidth() * dispScale()) / 2f;
        }

        private float dispY() {
            return (getHeight() - bitmap.getHeight() * dispScale()) / 2f;
        }

        private float toFracX(float viewX) {
            return clamp01((viewX - dispX()) / (bitmap.getWidth() * dispScale()));
        }

        private float toFracY(float viewY) {
            return clamp01((viewY - dispY()) / (bitmap.getHeight() * dispScale()));
        }

        private float frameX(float frac) {
            return dispX() + frac * bitmap.getWidth() * dispScale();
        }

        private float frameY(float frac) {
            return dispY() + frac * bitmap.getHeight() * dispScale();
        }

        private static float clamp01(float v) {
            return Math.max(0f, Math.min(1f, v));
        }

        private void initFromPrefs() {
            int l = Prefs.number(BgCropActivity.this, Prefs.BG_CROP_L, 0);
            int t = Prefs.number(BgCropActivity.this, Prefs.BG_CROP_T, 0);
            int r = Prefs.number(BgCropActivity.this, Prefs.BG_CROP_R, 1000);
            int b = Prefs.number(BgCropActivity.this, Prefs.BG_CROP_B, 1000);
            if (r <= l || b <= t) {
                l = 0; t = 0; r = 1000; b = 1000;
            }
            if (l == 0 && t == 0 && r == 1000 && b == 1000) {
                // No crop chosen yet: largest centered frame at keyboard aspect.
                float imageAspect = bitmap.getWidth() / (float) bitmap.getHeight();
                float fw;
                float fh;
                if (imageAspect > FRAME_ASPECT) {
                    fh = 1f;
                    fw = FRAME_ASPECT / imageAspect;
                } else {
                    fw = 1f;
                    fh = imageAspect / FRAME_ASPECT;
                }
                cl = (1f - fw) / 2f;
                ct = (1f - fh) / 2f;
                cr = cl + fw;
                cb = ct + fh;
            } else {
                cl = l / 1000f;
                ct = t / 1000f;
                cr = r / 1000f;
                cb = b / 1000f;
            }
            initialized = true;
        }

        /** Current crop rectangle as permille fractions of the source. */
        int[] cropPermille() {
            return new int[] {Math.round(cl * 1000), Math.round(ct * 1000),
                    Math.round(cr * 1000), Math.round(cb * 1000)};
        }

        @Override
        protected void onSizeChanged(int w, int h, int oldw, int oldh) {
            super.onSizeChanged(w, h, oldw, oldh);
            if (!initialized && w > 0 && h > 0) initFromPrefs();
        }

        @Override
        protected void onDraw(Canvas canvas) {
            canvas.drawColor(theme.background);
            float dw = bitmap.getWidth() * dispScale();
            float dh = bitmap.getHeight() * dispScale();
            canvas.drawBitmap(bitmap, null,
                    new RectF(dispX(), dispY(), dispX() + dw, dispY() + dh), paint);
            float x0 = frameX(cl);
            float y0 = frameY(ct);
            float x1 = frameX(cr);
            float y1 = frameY(cb);
            // Dim everything outside the frame.
            canvas.drawRect(0, 0, getWidth(), y0, dimPaint);
            canvas.drawRect(0, y1, getWidth(), getHeight(), dimPaint);
            canvas.drawRect(0, y0, x0, y1, dimPaint);
            canvas.drawRect(x1, y0, getWidth(), y1, dimPaint);
            // Rule-of-thirds guides inside the frame.
            borderPaint.setStrokeWidth(dp(1));
            borderPaint.setAlpha(90);
            for (int i = 1; i <= 2; i++) {
                float x = x0 + (x1 - x0) * i / 3f;
                float y = y0 + (y1 - y0) * i / 3f;
                canvas.drawLine(x, y0, x, y1, borderPaint);
                canvas.drawLine(x0, y, x1, y, borderPaint);
            }
            borderPaint.setAlpha(255);
            borderPaint.setStrokeWidth(dp(2));
            canvas.drawRect(x0, y0, x1, y1, borderPaint);
            // Corner handles (L marks at each corner).
            float len = dp(22);
            float[][] corners = {{x0, y0, 1, 1}, {x1, y0, -1, 1}, {x0, y1, 1, -1}, {x1, y1, -1, -1}};
            for (float[] c : corners) {
                canvas.drawLine(c[0], c[1], c[0] + len * c[2], c[1], handlePaint);
                canvas.drawLine(c[0], c[1], c[0], c[1] + len * c[3], handlePaint);
            }
        }

        private Mode hitCorner(float x, float y) {
            float fx0 = frameX(cl);
            float fy0 = frameY(ct);
            float fx1 = frameX(cr);
            float fy1 = frameY(cb);
            float radius = dp(40);
            Mode best = Mode.NONE;
            float bestDist = radius;
            Mode[] modes = {Mode.TL, Mode.TR, Mode.BL, Mode.BR};
            float[][] pts = {{fx0, fy0}, {fx1, fy0}, {fx0, fy1}, {fx1, fy1}};
            for (int i = 0; i < pts.length; i++) {
                float d = (float) Math.hypot(x - pts[i][0], y - pts[i][1]);
                if (d < bestDist) {
                    bestDist = d;
                    best = modes[i];
                }
            }
            return best;
        }

        @Override
        public boolean onTouchEvent(MotionEvent e) {
            switch (e.getActionMasked()) {
                case MotionEvent.ACTION_DOWN: {
                    if (!initialized) return false;
                    Mode corner = hitCorner(e.getX(), e.getY());
                    if (corner != Mode.NONE) {
                        mode = corner;
                    } else {
                        mode = Mode.MOVE;
                        grabDx = toFracX(e.getX()) - cl;
                        grabDy = toFracY(e.getY()) - ct;
                    }
                    getParent().requestDisallowInterceptTouchEvent(true);
                    return true;
                }
                case MotionEvent.ACTION_MOVE: {
                    if (mode == Mode.NONE) return true;
                    float fx = toFracX(e.getX());
                    float fy = toFracY(e.getY());
                    switch (mode) {
                        case MOVE: {
                            float w = cr - cl;
                            float h = cb - ct;
                            cl = Math.max(0f, Math.min(1f - w, fx - grabDx));
                            ct = Math.max(0f, Math.min(1f - h, fy - grabDy));
                            cr = cl + w;
                            cb = ct + h;
                            break;
                        }
                        case TL:
                            cl = Math.max(0f, Math.min(cr - MIN_FRAC, fx));
                            ct = Math.max(0f, Math.min(cb - MIN_FRAC, fy));
                            break;
                        case TR:
                            cr = Math.min(1f, Math.max(cl + MIN_FRAC, fx));
                            ct = Math.max(0f, Math.min(cb - MIN_FRAC, fy));
                            break;
                        case BL:
                            cl = Math.max(0f, Math.min(cr - MIN_FRAC, fx));
                            cb = Math.min(1f, Math.max(ct + MIN_FRAC, fy));
                            break;
                        case BR:
                            cr = Math.min(1f, Math.max(cl + MIN_FRAC, fx));
                            cb = Math.min(1f, Math.max(ct + MIN_FRAC, fy));
                            break;
                        default:
                            break;
                    }
                    invalidate();
                    return true;
                }
                case MotionEvent.ACTION_UP:
                case MotionEvent.ACTION_CANCEL:
                    mode = Mode.NONE;
                    return true;
                default:
                    return false;
            }
        }
    }
}
