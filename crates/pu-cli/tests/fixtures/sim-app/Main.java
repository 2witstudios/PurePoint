package com.purepoint.simtest;

import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.location.Location;
import android.location.LocationListener;
import android.location.LocationManager;
import android.os.Bundle;
import android.util.Log;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/**
 * What `sim_e2e.rs` drives: a field, a button that greets, and rows to scroll and tap. It says
 * what reaches it: shakes, volume keys, its place, the text size and what it may use.
 */
public class Main extends Activity implements SensorEventListener, LocationListener {
    private static final String[] MAY = {
        "camera", "CAMERA", "microphone", "RECORD_AUDIO", "photos", "READ_MEDIA_IMAGES",
        "contacts", "READ_CONTACTS", "calendar", "READ_CALENDAR",
        "location", "ACCESS_FINE_LOCATION", "notifications", "POST_NOTIFICATIONS"
    };
    private TextView said;
    private TextView state;
    private String place = "Nowhere";
    private int turns;
    private float push;

    private void say(String text) {
        said.setText(text);
        Log.i("PuSimTest", text);
    }

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        said = new TextView(this);
        said.setTextSize(20);
        page.addView(said);
        EditText name = new EditText(this);
        name.setHint("Name");
        name.setSingleLine(true);
        page.addView(name);
        Button greet = new Button(this);
        greet.setText("Greet");
        greet.setAllCaps(false);
        greet.setOnClickListener(v -> say("Hello, " + name.getText()));
        page.addView(greet);
        LinearLayout rows = new LinearLayout(this);
        rows.setOrientation(LinearLayout.VERTICAL);
        for (int i = 1; i <= 40; i++) {
            Button row = new Button(this);
            row.setText("Row " + i);
            row.setAllCaps(false);
            row.setOnClickListener(v -> say("Tapped " + row.getText()));
            rows.addView(row);
        }
        ScrollView list = new ScrollView(this);
        list.addView(rows);
        page.addView(list);
        FrameLayout all = new FrameLayout(this);
        all.setFitsSystemWindows(true);
        all.addView(page);
        // Over the list, which still gets the touches.
        state = new TextView(this);
        state.setTextSize(10);
        state.setBackgroundColor(Color.WHITE);
        all.addView(state, corner(200, -2, Gravity.BOTTOM | Gravity.LEFT));
        // Red to its edges: a picture of it shows whether it was cut out in the right place.
        View red = new View(this);
        red.setBackgroundColor(Color.RED);
        red.setContentDescription("Red square");
        all.addView(red, corner(80, 40, Gravity.BOTTOM | Gravity.RIGHT));
        setContentView(all);
        say("Ready");
        link(getIntent());
    }

    private FrameLayout.LayoutParams corner(int width, int height, int gravity) {
        float scale = getResources().getDisplayMetrics().density;
        FrameLayout.LayoutParams at =
            new FrameLayout.LayoutParams(
                Math.round(width * scale), height < 0 ? height : Math.round(height * scale), gravity);
        int margin = Math.round(20 * scale);
        at.setMargins(margin, margin, margin, margin);
        return at;
    }

    private boolean may(String permission) {
        return checkSelfPermission("android.permission." + permission)
            == PackageManager.PERMISSION_GRANTED;
    }

    private void look() {
        StringBuilder text = new StringBuilder("May:");
        for (int i = 0; i < MAY.length; i += 2)
            text.append(' ').append(MAY[i]).append(may(MAY[i + 1]) ? " yes" : " no");
        float size = getResources().getConfiguration().fontScale;
        state.setText(text + "\nText " + size + "\n" + place);
    }

    @Override
    protected void onResume() {
        super.onResume();
        SensorManager sensors = getSystemService(SensorManager.class);
        Sensor moves = sensors.getDefaultSensor(Sensor.TYPE_ACCELEROMETER);
        sensors.registerListener(this, moves, SensorManager.SENSOR_DELAY_GAME);
        if (may("ACCESS_FINE_LOCATION"))
            getSystemService(LocationManager.class)
                .requestLocationUpdates(LocationManager.GPS_PROVIDER, 0, 0, this);
        look();
    }

    @Override
    protected void onPause() {
        super.onPause();
        getSystemService(SensorManager.class).unregisterListener(this);
        getSystemService(LocationManager.class).removeUpdates(this);
    }

    @Override
    public void onSensorChanged(SensorEvent event) {
        float now = event.values[0];
        if (Math.abs(now) < 15) return;
        if (now * push < 0 && ++turns == 4) say("Shaken");
        push = now;
    }

    @Override
    public void onAccuracyChanged(Sensor sensor, int accuracy) {}

    @Override
    public void onLocationChanged(Location at) {
        place =
            String.format(
                java.util.Locale.ROOT, "At %.3f %.3f", at.getLatitude(), at.getLongitude());
        look();
    }

    @Override
    public void onProviderEnabled(String provider) {}

    @Override
    public void onProviderDisabled(String provider) {}

    @Override
    public boolean onKeyDown(int key, KeyEvent event) {
        if (key == KeyEvent.KEYCODE_VOLUME_UP) say("Louder");
        else if (key == KeyEvent.KEYCODE_VOLUME_DOWN) say("Quieter");
        else return super.onKeyDown(key, event);
        return true;
    }

    @Override
    protected void onNewIntent(Intent intent) {
        link(intent);
    }

    private void link(Intent intent) {
        if (intent.getData() != null) say("Opened " + intent.getData());
    }
}
