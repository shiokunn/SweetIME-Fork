package io.github.sweetime;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Color;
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
 * the keyboard: drag to pan, pinch to zoom. The chosen rectangle is saved
 * as permille fractions (Prefs.BG_CROP_*) and applied by Theme when the
 * image is decoded. The preview rectangle is this view itself, matching
 * the keyboard's wide-short aspect only loosely — the saved fractions are
 * aspect-correct relative to the source image.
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
        title.setText("切り抜く範囲を選んでください（ドラッグで移動、ピンチで拡大）");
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

    /** Pan/pinch viewport over the source image; the view area is the crop. */
    private final class CropView extends View {
        private final Bitmap bitmap;
        private final Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
        private final Paint gridPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private float scale = 1f;
        private float tx;
        private float ty;
        private boolean initialized;
        private int activePointerId = -1;
        private float lastX;
        private float lastY;
        private float pinchStartDist;
        private float pinchStartScale;
        private float pinchAnchorX; // image point under the pinch midpoint
        private float pinchAnchorY;

        CropView(Bitmap bitmap) {
            super(BgCropActivity.this);
            this.bitmap = bitmap;
            gridPaint.setStrokeWidth(dp(1));
            gridPaint.setColor(theme.accent);
            gridPaint.setAlpha(160);
        }

        private float coverScale() {
            return Math.max(getWidth() / (float) bitmap.getWidth(),
                    getHeight() / (float) bitmap.getHeight());
        }

        private void clampTranslation() {
            float w = bitmap.getWidth() * scale;
            float h = bitmap.getHeight() * scale;
            tx = w >= getWidth() ? Math.max(getWidth() - w, Math.min(0, tx))
                    : (getWidth() - w) / 2f;
            ty = h >= getHeight() ? Math.max(getHeight() - h, Math.min(0, ty))
                    : (getHeight() - h) / 2f;
        }

        private void initFromPrefs() {
            int l = Prefs.number(BgCropActivity.this, Prefs.BG_CROP_L, 0);
            int t = Prefs.number(BgCropActivity.this, Prefs.BG_CROP_T, 0);
            int r = Prefs.number(BgCropActivity.this, Prefs.BG_CROP_R, 1000);
            int b = Prefs.number(BgCropActivity.this, Prefs.BG_CROP_B, 1000);
            if (r <= l || b <= t) {
                l = 0; t = 0; r = 1000; b = 1000;
            }
            float fw = (r - l) / 1000f;
            float fh = (b - t) / 1000f;
            scale = Math.max(getWidth() / (bitmap.getWidth() * fw),
                    getHeight() / (bitmap.getHeight() * fh));
            scale = Math.max(scale, coverScale());
            tx = -l / 1000f * bitmap.getWidth() * scale;
            ty = -t / 1000f * bitmap.getHeight() * scale;
            clampTranslation();
            initialized = true;
        }

        /** Current crop rectangle as permille fractions of the source. */
        int[] cropPermille() {
            float l = clamp01(-tx / scale / bitmap.getWidth());
            float t = clamp01(-ty / scale / bitmap.getHeight());
            float r = clamp01((getWidth() - tx) / scale / bitmap.getWidth());
            float b = clamp01((getHeight() - ty) / scale / bitmap.getHeight());
            return new int[] {Math.round(l * 1000), Math.round(t * 1000),
                    Math.round(r * 1000), Math.round(b * 1000)};
        }

        private static float clamp01(float v) {
            return Math.max(0f, Math.min(1f, v));
        }

        @Override
        protected void onSizeChanged(int w, int h, int oldw, int oldh) {
            super.onSizeChanged(w, h, oldw, oldh);
            if (!initialized && w > 0 && h > 0) initFromPrefs();
        }

        @Override
        protected void onDraw(Canvas canvas) {
            canvas.drawColor(theme.background);
            float dw = bitmap.getWidth() * scale;
            float dh = bitmap.getHeight() * scale;
            canvas.drawBitmap(bitmap, null, new RectF(tx, ty, tx + dw, ty + dh), paint);
            // Rule-of-thirds guides + frame.
            for (int i = 1; i <= 2; i++) {
                float x = getWidth() * i / 3f;
                float y = getHeight() * i / 3f;
                canvas.drawLine(x, 0, x, getHeight(), gridPaint);
                canvas.drawLine(0, y, getWidth(), y, gridPaint);
            }
            gridPaint.setStrokeWidth(dp(2));
            canvas.drawRect(1, 1, getWidth() - 1, getHeight() - 1, gridPaint);
            gridPaint.setStrokeWidth(dp(1));
        }

        @Override
        public boolean onTouchEvent(MotionEvent e) {
            switch (e.getActionMasked()) {
                case MotionEvent.ACTION_DOWN: {
                    activePointerId = e.getPointerId(0);
                    lastX = e.getX();
                    lastY = e.getY();
                    getParent().requestDisallowInterceptTouchEvent(true);
                    return true;
                }
                case MotionEvent.ACTION_POINTER_DOWN: {
                    if (e.getPointerCount() == 2) {
                        float dx = e.getX(0) - e.getX(1);
                        float dy = e.getY(0) - e.getY(1);
                        pinchStartDist = (float) Math.hypot(dx, dy);
                        pinchStartScale = scale;
                        float mx = (e.getX(0) + e.getX(1)) / 2f;
                        float my = (e.getY(0) + e.getY(1)) / 2f;
                        pinchAnchorX = (mx - tx) / scale;
                        pinchAnchorY = (my - ty) / scale;
                    }
                    return true;
                }
                case MotionEvent.ACTION_MOVE: {
                    if (e.getPointerCount() == 2 && pinchStartDist > 0) {
                        float dx = e.getX(0) - e.getX(1);
                        float dy = e.getY(0) - e.getY(1);
                        float dist = (float) Math.hypot(dx, dy);
                        float mx = (e.getX(0) + e.getX(1)) / 2f;
                        float my = (e.getY(0) + e.getY(1)) / 2f;
                        float cover = coverScale();
                        scale = Math.max(cover, Math.min(cover * 6f,
                                pinchStartScale * dist / pinchStartDist));
                        tx = mx - pinchAnchorX * scale;
                        ty = my - pinchAnchorY * scale;
                        clampTranslation();
                        invalidate();
                    } else if (e.getActionIndex() == 0 && activePointerId == e.getPointerId(0)) {
                        tx += e.getX() - lastX;
                        ty += e.getY() - lastY;
                        lastX = e.getX();
                        lastY = e.getY();
                        clampTranslation();
                        invalidate();
                    }
                    return true;
                }
                case MotionEvent.ACTION_UP:
                case MotionEvent.ACTION_CANCEL: {
                    activePointerId = -1;
                    pinchStartDist = 0;
                    return true;
                }
                case MotionEvent.ACTION_POINTER_UP: {
                    if (e.getPointerCount() == 2) {
                        // Back to single-pointer drag with the remaining finger.
                        int remaining = e.getActionIndex() == 0 ? 1 : 0;
                        activePointerId = e.getPointerId(remaining);
                        lastX = e.getX(remaining);
                        lastY = e.getY(remaining);
                        pinchStartDist = 0;
                    }
                    return true;
                }
                default:
                    return false;
            }
        }
    }
}
