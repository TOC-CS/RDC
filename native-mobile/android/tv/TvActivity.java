package org.tocministries.rdc.tv;

import android.app.Activity;
import android.os.Bundle;
import android.text.InputType;
import android.view.View;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.net.URI;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.tocministries.rdc.mobile.GatewayContract;
import org.tocministries.rdc.mobile.StatusRequest;

public final class TvActivity extends Activity {
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private EditText gateway, token;
    private TextView status;
    private Button check;
    private int generation;
    private boolean busy;

    private int dp(int value) {
        return Math.round(value * getResources().getDisplayMetrics().density);
    }

    @Override public void onCreate(Bundle saved) {
        super.onCreate(saved);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        ScrollView scroll = new ScrollView(this);
        scroll.setFillViewport(true);
        scroll.setBackgroundColor(0xff101f32);
        LinearLayout column = new LinearLayout(this);
        column.setOrientation(LinearLayout.VERTICAL);
        column.setPadding(dp(48), dp(27), dp(48), dp(27));
        column.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        LinearLayout controls = new LinearLayout(this);
        controls.setOrientation(LinearLayout.VERTICAL);
        scroll.addView(controls);

        TextView title = new TextView(this);
        title.setText("RDC TV   /   Gateway status");
        title.setTextColor(0xff63e1ca);
        title.setTextSize(26);
        column.addView(title);
        status = new TextView(this);
        status.setTextSize(19);
        status.setTextColor(0xffffffff);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        status.setText("Use Up and Down to move. Press Select to type or choose a button.");
        column.addView(status);

        gateway = new EditText(this);
        gateway.setHint("Trusted gateway, for example https://gateway.example");
        gateway.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        gateway.setImeOptions(EditorInfo.IME_ACTION_NEXT);
        token = new EditText(this);
        token.setHint("Read-only mobile token");
        token.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        token.setImeOptions(EditorInfo.IME_ACTION_DONE | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        gateway.setSingleLine();
        token.setSingleLine();
        check = new Button(this);
        check.setText("Check status");
        check.setOnClickListener(v -> checkStatus());
        Button clear = new Button(this);
        clear.setText("Clear screen");
        clear.setOnClickListener(v -> {
            discard();
            gateway.setText("");
            gateway.requestFocus();
        });
        View previous = null;
        for (TextView item : new TextView[]{gateway, token, check, clear}) {
            item.setId(View.generateViewId());
            item.setSaveEnabled(false);
            item.setFocusable(true);
            item.setTextSize(18);
            if (previous != null) {
                previous.setNextFocusDownId(item.getId());
                previous.setNextFocusForwardId(item.getId());
                item.setNextFocusUpId(previous.getId());
            }
            item.setOnFocusChangeListener((v, focused) -> {
                v.setBackgroundColor(focused ? 0xff146059 : 0xff223448);
                ((TextView) v).setTextColor(0xffffffff);
            });
            item.setPadding(dp(14), dp(11), dp(14), dp(11));
            controls.addView(item);
            previous = item;
        }
        column.addView(scroll, new LinearLayout.LayoutParams(-1, 0, 1));
        column.setBackgroundColor(0xff101f32);
        setContentView(column);
        gateway.requestFocus();
    }

    private void checkStatus() {
        if (busy) return;
        final URI endpoint;
        final String bearer;
        try {
            endpoint = GatewayContract.statusUri(gateway.getText().toString());
            bearer = GatewayContract.token(token.getText().toString());
        } catch (IllegalArgumentException invalid) {
            status.setText("Check the HTTPS gateway address and read-only token.");
            return;
        } finally {
            token.setText("");
        }
        int request = ++generation;
        busy = true;
        gateway.setEnabled(false);
        token.setEnabled(false);
        check.setText("Checking...");
        status.setText("Requesting a status snapshot.");
        worker.execute(() -> {
            String result;
            try {
                result = StatusRequest.fetch(endpoint, bearer);
            } catch (Exception failed) {
                result = "Status unavailable. Check the gateway, connection and token.";
            }
            final String display = result;
            runOnUiThread(() -> {
                if (isDestroyed() || isFinishing()) return;
                busy = false;
                gateway.setEnabled(true);
                token.setEnabled(true);
                check.setText("Check status");
                status.setText(request == generation ? "Last check: " + display : "Ready for a new check.");
            });
        });
    }

    private void discard() {
        generation++;
        token.setText("");
        status.setText(busy ? "Previous result discarded. Waiting for the request to finish."
                : "Ready for a new check.");
    }

    @Override protected void onPause() {
        discard();
        super.onPause();
    }

    @Override protected void onDestroy() {
        worker.shutdownNow();
        super.onDestroy();
    }
}
