package org.tocministries.rdc.mobile;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.net.URI;
import android.os.SystemClock;
import java.nio.charset.StandardCharsets;
import javax.net.ssl.HttpsURLConnection;
import org.json.JSONObject;

/** Reuse the phone origin, token and presentation rules without changing the phone APK. */
public final class StatusRequest {
    private StatusRequest() {}

    public static String fetch(URI endpoint, String token) throws Exception {
        HttpsURLConnection http = (HttpsURLConnection) endpoint.toURL().openConnection();
        try {
            http.setConnectTimeout(10000);
            http.setReadTimeout(10000);
            http.setInstanceFollowRedirects(false);
            http.setUseCaches(false);
            http.setRequestMethod("POST");
            http.setRequestProperty("Authorization", "Bearer " + token);
            http.setRequestProperty("Accept", "application/json");
            http.setDoOutput(true);
            http.setFixedLengthStreamingMode(0);
            http.getOutputStream().close();
            if (http.getResponseCode() != 200) throw new IllegalArgumentException();
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            try (InputStream in = http.getInputStream()) {
                long deadline = SystemClock.elapsedRealtime() + 15000;
                byte[] buffer = new byte[1024];
                int count;
                while ((count = in.read(buffer)) != -1) {
                    if (Thread.currentThread().isInterrupted()
                            || SystemClock.elapsedRealtime() > deadline || bytes.size() + count > 8192)
                        throw new IllegalArgumentException();
                    bytes.write(buffer, 0, count);
                }
            }
            JSONObject response = new JSONObject(new String(bytes.toByteArray(), StandardCharsets.UTF_8));
            Object online = response.opt("online"), pending = response.opt("pending_operations");
            if (!Boolean.TRUE.equals(response.opt("ok")) || !(online instanceof Boolean)
                    || !(pending instanceof Integer || pending instanceof Long))
                throw new IllegalArgumentException();
            return GatewaySummary.render((Boolean) online, ((Number) pending).longValue());
        } finally {
            http.disconnect();
        }
    }
}
