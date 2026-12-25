package com.purepoint.simtest;

import android.app.Activity;
import android.content.Intent;
import android.os.Bundle;
import android.util.Log;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

/** What `sim_e2e.rs` drives: a field, a button that greets, and rows to scroll and tap. */
public class Main extends Activity {
    private TextView said;

    private void say(String text) {
        said.setText(text);
        Log.i("PuSimTest", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout page = new LinearLayout(this);
        page.setOrientation(LinearLayout.VERTICAL);
        page.setFitsSystemWindows(true);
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
        setContentView(page);
        say("Ready");
        link(getIntent());
    }

    @Override
    protected void onNewIntent(Intent intent) {
        link(intent);
    }

    private void link(Intent intent) {
        if (intent.getData() != null) say("Opened " + intent.getData());
    }
}
