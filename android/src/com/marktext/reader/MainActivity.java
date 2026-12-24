package com.marktext.reader;

import android.app.Activity;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.ActivityInfo;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.Color;
import android.graphics.Typeface;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.print.PrintManager;
import android.provider.OpenableColumns;
import android.text.Editable;
import android.text.TextWatcher;
import android.util.Log;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.TextView;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.regex.PatternSyntaxException;

/**
 * MarkText 阅读器安卓版 v2：与桌面版功能对齐的移动定制界面。
 * 顶栏（标题/编辑/打开）+ WebView 阅读区 + 底部导航（阅读/目录/搜索/最近/设置）
 * + 抽屉目录/最近 + 源码编辑层 + 状态行（内核/字数/字符/段落/渲染耗时/失败原因）。
 * 解析渲染走 Rust reader-core（JNI arm64 .so，接口 v2），失败明示并兜底。
 * 33 套主题与桌面 gui 同源生成（Themes.java / themes.inc.rs，sync.sh 同步）；
 * 偏好键名对齐桌面 prefs.rs（theme/language/autoSave/typewriter/...）。
 * 零权限：文件走 SAF 系统选择器，分享/打开 .md 走 intent，导出走 SAF 创建，
 * PDF 走系统打印。KaTeX/Mermaid 资源离线打包在 assets（与桌面 Web 层同版本）。
 */
public class MainActivity extends Activity {
    private static final int REQ_OPEN = 42;
    private static final int REQ_CREATE_MD = 43;
    private static final int REQ_CREATE_HTML = 44;
    private static final int REQ_CREATE_TXT = 45;
    private static final int REQ_SAVE_AS = 46;
    private static final int TAB_READ = 0, TAB_TOC = 1, TAB_SEARCH = 2, TAB_RECENT = 3, TAB_SETTINGS = 4;

    private WebView web;
    private TextView titleView, statusView, searchInfo, fontLabel, lineLabel, themeLabel, aboutView;
    private LinearLayout topBar, bottomBar, tocPanel, searchPanel, settingsPanel, recentPanel, editorPanel;
    private LinearLayout tocList, recentList;
    private EditText searchBox, replaceBox, editor;
    private CheckBox caseBox, regexBox, wholeBox;
    private Button[] navBtns = new Button[5];
    private Button editBtn, focusExitBtn, rotateBtn;
    private CheckBox landscapeBox;
    private final List<Button> themeBtns = new ArrayList<>();
    private final List<CheckBox> settingBoxes = new ArrayList<>();
    private final List<TextView> panelTitles = new ArrayList<>();

    private String markdown = "";
    private String savedSource = "";
    private String docName = "示例文档";
    private Uri currentUri = null;
    private int activeTab = 0;
    private boolean editorOpen = false;
    private String pendingExport = null;
    private final ArrayDeque<String> undoStack = new ArrayDeque<>();
    private final ArrayDeque<String> redoStack = new ArrayDeque<>();
    private String lastSnapshot = "";
    private final Handler handler = new Handler(Looper.getMainLooper());
    private boolean resumedOnce = false;

    // 偏好（键名对齐桌面 prefs.rs）
    private SharedPreferences prefs;
    private String themeId = "light", lightThemeId = "light", darkThemeId = "dark";
    private boolean followSystem = false, en = false;
    private int fontPct = 100, linePct = 160;
    private boolean autoSave = false, lineNumbers = true, typewriter = false;
    private boolean focusMode = false, richRender = true;
    private boolean landscapeMode = false;
    private boolean searchCase = false, searchRegex = false, searchWhole = false;

    private String L(String zh, String english) { return en ? english : zh; }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        prefs = getSharedPreferences("reader", MODE_PRIVATE);
        loadPrefs();
        applyRequestedOrientation();
        buildUi();
        applyChrome();
        if (!handleIntent(getIntent())) {
            String last = prefs.getString("lastUri", null);
            boolean restored = false;
            if (last != null && hasPersisted(Uri.parse(last), false)) {
                restored = openUri(Uri.parse(last), false, false);
            }
            if (!restored) loadAssetDemo();
        }
        selectTab(TAB_READ);
        handler.postDelayed(autosaveTick, 5000);
    }

    @Override
    protected void onDestroy() {
        handler.removeCallbacksAndMessages(null);
        super.onDestroy();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleIntent(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        // 文件监听的移动等价物：回前台时若原文件被外部改动且本地未改，自动重载
        if (!resumedOnce) { resumedOnce = true; return; }
        if (currentUri == null || isDirty() || markdown.length() > 500_000) return;
        try (InputStream in = getContentResolver().openInputStream(currentUri)) {
            if (in == null) return;
            String now = readAll(in);
            if (!now.equals(markdown)) {
                markdown = now;
                savedSource = now;
                lastSnapshot = now;
                if (editorOpen) editor.setText(now);
                render();
                status(L("文件已在外部变更，已重新加载 · ", "Reloaded external change · ") + docName);
            }
        } catch (Exception e) {
            Log.w("MarkTextReader", "外部变更检查失败", e);
        }
    }

    private final Runnable autosaveTick = new Runnable() {
        @Override public void run() {
            if (autoSave && isDirty() && currentUri != null && hasPersisted(currentUri, true)) {
                saveTo(currentUri, false);
            }
            handler.postDelayed(this, 5000);
        }
    };

    private void loadPrefs() {
        // v1 迁移：旧 theme 下标 0浅 1深 2护眼 3Nord -> v2 主题 id
        if (prefs.getAll().get("theme") instanceof Integer) {
            int old = prefs.getInt("theme", 0);
            String[] map = {"light", "dark", "solarized-light", "nord"};
            themeId = map[Math.max(0, Math.min(old, 3))];
            prefs.edit().remove("theme").putString("theme", themeId).apply();
        } else {
            themeId = prefs.getString("theme", "light");
        }
        lightThemeId = prefs.getString("lightModeTheme", "light");
        darkThemeId = prefs.getString("darkModeTheme", "dark");
        followSystem = prefs.getBoolean("followSystemTheme", false);
        en = "en".equals(prefs.getString("language", "zh"));
        fontPct = prefs.getInt("fontPct", 100);
        linePct = prefs.getInt("linePct", 160);
        autoSave = prefs.getBoolean("autoSave", false);
        lineNumbers = prefs.getBoolean("codeBlockLineNumbers", true);
        typewriter = prefs.getBoolean("typewriter", false);
        focusMode = prefs.getBoolean("focusMode", false);
        richRender = prefs.getBoolean("richRender", true);
        searchCase = prefs.getBoolean("searchCaseSensitive", false);
        searchRegex = prefs.getBoolean("searchRegex", false);
        searchWhole = prefs.getBoolean("searchWholeWord", false);
        landscapeMode = prefs.getBoolean("landscapeMode", false);
    }

    private void applyRequestedOrientation() {
        // 固定方向锁：只由界面控件切换，不读取重力/陀螺仪传感器
        setRequestedOrientation(landscapeMode
            ? ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
            : ActivityInfo.SCREEN_ORIENTATION_PORTRAIT);
    }

    private void setLandscapeMode(boolean on) {
        landscapeMode = on;
        prefs.edit().putBoolean("landscapeMode", landscapeMode).apply();
        applyRequestedOrientation();
        updateRotateLabel();
        status(landscapeMode
            ? L("已锁定横屏（点「竖屏」切回，不随陀螺仪转动）", "Landscape locked (manual)")
            : L("已锁定竖屏", "Portrait locked"));
    }

    private void updateRotateLabel() {
        if (rotateBtn != null) {
            rotateBtn.setText(landscapeMode ? L("竖屏", "Portrait") : L("横屏", "Landscape"));
        }
        if (landscapeBox != null && landscapeBox.isChecked() != landscapeMode) {
            landscapeBox.setChecked(landscapeMode);
        }
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        // Manifest 已声明 orientation|screenSize：Activity 不重建，
        // WebView 阅读位置与编辑内容保留，仅同步方向控件状态。
        landscapeMode = newConfig.orientation == Configuration.ORIENTATION_LANDSCAPE;
        updateRotateLabel();
    }

    private int themeIdx() {
        String id = themeId;
        if (followSystem) {
            int night = getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK;
            id = night == Configuration.UI_MODE_NIGHT_YES ? darkThemeId : lightThemeId;
        }
        return Themes.indexOf(id);
    }

    // ---------- 界面搭建 ----------
    private int dp(int v) { return (int) (v * getResources().getDisplayMetrics().density + 0.5f); }

    private Button btn(String text, View.OnClickListener l) {
        Button b = new Button(this);
        b.setText(text);
        b.setTextSize(15);
        b.setAllCaps(false);
        b.setMinHeight(dp(52));
        b.setBackgroundColor(Color.TRANSPARENT);
        b.setOnClickListener(l);
        return b;
    }

    private void buildUi() {
        themeBtns.clear();
        settingBoxes.clear();
        panelTitles.clear();
        landscapeBox = null;
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);

        topBar = new LinearLayout(this);
        topBar.setOrientation(LinearLayout.HORIZONTAL);
        topBar.setGravity(Gravity.CENTER_VERTICAL);
        topBar.setPadding(dp(16), dp(6), dp(8), dp(6));
        titleView = new TextView(this);
        titleView.setText(L("MarkText 阅读器", "MarkText Reader"));
        titleView.setTextSize(18);
        titleView.setTypeface(Typeface.DEFAULT_BOLD);
        titleView.setSingleLine(true);
        titleView.setEllipsize(android.text.TextUtils.TruncateAt.END);
        topBar.addView(titleView, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));
        rotateBtn = btn(L("横屏", "Landscape"), v -> setLandscapeMode(!landscapeMode));
        rotateBtn.setTextSize(13);
        topBar.addView(rotateBtn);
        editBtn = btn(L("编辑", "Edit"), v -> toggleEditor());
        topBar.addView(editBtn);
        topBar.addView(btn(L("打开", "Open"), v -> openPicker()));
        root.addView(topBar);

        FrameLayout stage = new FrameLayout(this);
        web = new WebView(this);
        WebSettings ws = web.getSettings();
        ws.setJavaScriptEnabled(true); // 本页 __jump + KaTeX/Mermaid（assets 本地资源）
        ws.setDomStorageEnabled(false);
        ws.setAllowFileAccess(true);   // 仅为加载 file:///android_asset/ 富渲染资源
        ws.setAllowContentAccess(false);
        ws.setAllowFileAccessFromFileURLs(false);
        ws.setAllowUniversalAccessFromFileURLs(false);
        ws.setBuiltInZoomControls(true);
        ws.setDisplayZoomControls(false);
        ws.setSupportZoom(true);
        // 不做整页缩略缩放：宽表在表内横向滚动，文字保持正常字号
        ws.setLoadWithOverviewMode(false);
        web.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest req) {
                Uri u = req.getUrl();
                String scheme = u.getScheme() == null ? "" : u.getScheme();
                if (u.toString().startsWith("file:///android_asset/") && u.getFragment() != null) {
                    web.evaluateJavascript(
                        "window.__jump && window.__jump(" + jsString(u.getFragment()) + ")", null);
                    return true;
                }
                if ("http".equals(scheme) || "https".equals(scheme) || "mailto".equals(scheme)) {
                    try {
                        startActivity(new Intent(Intent.ACTION_VIEW, u));
                    } catch (Exception e) {
                        Log.e("MarkTextReader", "打开外链失败", e);
                        toast(L("打开链接失败：", "Failed to open link: ") + e.getMessage());
                    }
                    return true;
                }
                if (!"about".equals(scheme)) {
                    Log.w("MarkTextReader", "拦截非白名单链接: " + u);
                    return true; // file/content/javascript 等一律拦截
                }
                return false;
            }
        });
        stage.addView(web, new FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        tocPanel = buildTocPanel();
        recentPanel = buildRecentPanel();
        searchPanel = buildSearchPanel();
        settingsPanel = buildSettingsPanel();
        editorPanel = buildEditorPanel();
        stage.addView(tocPanel);
        stage.addView(recentPanel);
        stage.addView(searchPanel);
        stage.addView(settingsPanel);
        stage.addView(editorPanel);

        focusExitBtn = btn(L("退出专注", "Exit Focus"), v -> setFocus(false));
        focusExitBtn.setVisibility(View.GONE);
        FrameLayout.LayoutParams flp = new FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT, dp(48), Gravity.BOTTOM | Gravity.END);
        flp.setMargins(0, 0, dp(16), dp(16));
        stage.addView(focusExitBtn, flp);

        root.addView(stage, new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));

        statusView = new TextView(this);
        statusView.setTextSize(11);
        statusView.setPadding(dp(16), dp(3), dp(16), dp(3));
        statusView.setSingleLine(true);
        statusView.setEllipsize(android.text.TextUtils.TruncateAt.END);
        root.addView(statusView);

        bottomBar = new LinearLayout(this);
        bottomBar.setOrientation(LinearLayout.HORIZONTAL);
        String[] tabs = {L("阅读", "Read"), L("目录", "TOC"), L("搜索", "Search"),
                         L("最近", "Recent"), L("设置", "Settings")};
        for (int i = 0; i < tabs.length; i++) {
            final int idx = i;
            navBtns[i] = btn(tabs[i], v -> selectTab(idx));
            navBtns[i].setTextSize(14);
            bottomBar.addView(navBtns[i], new LinearLayout.LayoutParams(0, dp(56), 1f));
        }
        root.addView(bottomBar);
        setContentView(root);
    }

    private LinearLayout panelBase(int gravity, int widthDp) {
        LinearLayout p = new LinearLayout(this);
        p.setOrientation(LinearLayout.VERTICAL);
        p.setVisibility(View.GONE);
        FrameLayout.LayoutParams lp = widthDp > 0
            ? new FrameLayout.LayoutParams(dp(widthDp), ViewGroup.LayoutParams.MATCH_PARENT, gravity)
            : new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT, gravity);
        p.setLayoutParams(lp);
        p.setElevation(dp(8));
        return p;
    }

    private TextView panelTitle(String s) {
        TextView t = new TextView(this);
        t.setText(s);
        t.setTextSize(16);
        t.setTypeface(Typeface.DEFAULT_BOLD);
        t.setPadding(dp(18), dp(14), dp(18), dp(8));
        panelTitles.add(t);
        return t;
    }

    private LinearLayout buildTocPanel() {
        LinearLayout p = panelBase(Gravity.END, 300);
        p.addView(panelTitle(L("目录", "Table of Contents")));
        ScrollView sv = new ScrollView(this);
        tocList = new LinearLayout(this);
        tocList.setOrientation(LinearLayout.VERTICAL);
        tocList.setPadding(dp(6), 0, dp(6), dp(24));
        sv.addView(tocList);
        p.addView(sv, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        return p;
    }

    private LinearLayout buildRecentPanel() {
        LinearLayout p = panelBase(Gravity.START, 300);
        p.addView(panelTitle(L("最近打开", "Recently Opened")));
        ScrollView sv = new ScrollView(this);
        recentList = new LinearLayout(this);
        recentList.setOrientation(LinearLayout.VERTICAL);
        recentList.setPadding(dp(6), 0, dp(6), dp(24));
        sv.addView(recentList);
        p.addView(sv, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        p.addView(btn(L("清除最近记录", "Clear Recent"), v -> {
            prefs.edit().remove("recent").apply();
            buildRecent();
            status(L("已清除最近记录", "Recent cleared"));
        }));
        return p;
    }

    private LinearLayout buildSearchPanel() {
        LinearLayout p = panelBase(Gravity.BOTTOM, 0);
        p.setPadding(dp(14), dp(6), dp(14), dp(14));
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setGravity(Gravity.CENTER_VERTICAL);
        searchBox = new EditText(this);
        searchBox.setHint(L("搜索全文", "Search"));
        searchBox.setSingleLine(true);
        searchBox.setTextSize(16);
        row.addView(searchBox, new LinearLayout.LayoutParams(0, dp(52), 1f));
        row.addView(btn(L("查找", "Find"), v -> doSearch()));
        row.addView(btn(L("上一个", "Prev"), v -> web.findNext(false)));
        row.addView(btn(L("下一个", "Next"), v -> web.findNext(true)));
        p.addView(row);

        LinearLayout row2 = new LinearLayout(this);
        row2.setOrientation(LinearLayout.HORIZONTAL);
        row2.setGravity(Gravity.CENTER_VERTICAL);
        replaceBox = new EditText(this);
        replaceBox.setHint(L("替换为", "Replace with"));
        replaceBox.setSingleLine(true);
        replaceBox.setTextSize(16);
        row2.addView(replaceBox, new LinearLayout.LayoutParams(0, dp(52), 1f));
        row2.addView(btn(L("替换", "Replace"), v -> doReplace(false)));
        row2.addView(btn(L("全部替换", "Replace All"), v -> doReplace(true)));
        p.addView(row2);

        LinearLayout opts = new LinearLayout(this);
        opts.setOrientation(LinearLayout.HORIZONTAL);
        caseBox = check(L("区分大小写", "Case"), searchCase, v -> {
            searchCase = caseBox.isChecked();
            prefs.edit().putBoolean("searchCaseSensitive", searchCase).apply();
        });
        wholeBox = check(L("全词", "Whole Word"), searchWhole, v -> {
            searchWhole = wholeBox.isChecked();
            prefs.edit().putBoolean("searchWholeWord", searchWhole).apply();
        });
        regexBox = check(L("正则", "Regex"), searchRegex, v -> {
            searchRegex = regexBox.isChecked();
            prefs.edit().putBoolean("searchRegex", searchRegex).apply();
        });
        opts.addView(caseBox);
        opts.addView(wholeBox);
        opts.addView(regexBox);
        p.addView(opts);

        searchInfo = new TextView(this);
        searchInfo.setTextSize(13);
        searchInfo.setPadding(dp(4), dp(4), 0, 0);
        p.addView(searchInfo);
        web.setFindListener((active, count, done) -> {
            if (done && count > 0) {
                searchInfo.setText(L("第 ", "") + (active + 1) + " / " + count + L(" 处", " matches"));
            }
        });
        return p;
    }

    private CheckBox check(String text, boolean value, View.OnClickListener l) {
        CheckBox c = new CheckBox(this);
        c.setText(text);
        c.setTextSize(14);
        c.setChecked(value);
        c.setMinHeight(dp(48));
        c.setOnClickListener(l);
        settingBoxes.add(c);
        return c;
    }

    private LinearLayout buildSettingsPanel() {
        LinearLayout p = panelBase(Gravity.BOTTOM, 0);
        p.setLayoutParams(new FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        ScrollView sv = new ScrollView(this);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(18), dp(6), dp(18), dp(28));
        box.addView(panelTitle(L("阅读设置", "Preferences")));

        // 主题：与桌面 33 套同表，两列网格
        themeLabel = new TextView(this);
        themeLabel.setTextSize(15);
        box.addView(themeLabel);
        box.addView(check(L("跟随系统深/浅", "Follow System Theme"), followSystem, v -> {
            followSystem = ((CheckBox) v).isChecked();
            prefs.edit().putBoolean("followSystemTheme", followSystem).apply();
            applyChrome();
            render();
        }));
        for (int i = 0; i < Themes.ID.length; i += 2) {
            LinearLayout row = new LinearLayout(this);
            row.setOrientation(LinearLayout.HORIZONTAL);
            for (int k = i; k < Math.min(i + 2, Themes.ID.length); k++) {
                final int idx = k;
                Button b = btn(Themes.NAME[k], v -> selectTheme(idx));
                b.setTextSize(13);
                themeBtns.add(b);
                row.addView(b, new LinearLayout.LayoutParams(0, dp(48), 1f));
            }
            box.addView(row);
        }

        fontLabel = new TextView(this);
        fontLabel.setTextSize(15);
        fontLabel.setPadding(0, dp(12), 0, 0);
        box.addView(fontLabel);
        LinearLayout fontRow = new LinearLayout(this);
        fontRow.setOrientation(LinearLayout.HORIZONTAL);
        fontRow.setGravity(Gravity.CENTER_VERTICAL);
        fontRow.addView(btn("A-", v -> setFont(fontPct - 10)));
        SeekBar seek = new SeekBar(this);
        seek.setMax(90); // 70%..160%
        seek.setProgress(fontPct - 70);
        seek.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar s, int prog, boolean fromUser) {
                fontPct = prog + 70;
                fontLabel.setText(L("字号：", "Font Size: ") + fontPct + "%");
            }
            @Override public void onStartTrackingTouch(SeekBar s) {}
            @Override public void onStopTrackingTouch(SeekBar s) { setFont(fontPct); }
        });
        fontRow.addView(seek, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));
        fontRow.addView(btn("A+", v -> setFont(fontPct + 10)));
        box.addView(fontRow);

        lineLabel = new TextView(this);
        lineLabel.setTextSize(15);
        box.addView(lineLabel);
        SeekBar lineSeek = new SeekBar(this);
        lineSeek.setMax(110); // 110%..220%，对齐桌面 lineHeight 1.1..2.2
        lineSeek.setProgress(linePct - 110);
        lineSeek.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar s, int prog, boolean fromUser) {
                linePct = prog + 110;
                lineLabel.setText(L("行高：", "Line Height: ") + (linePct / 100f));
            }
            @Override public void onStartTrackingTouch(SeekBar s) {}
            @Override public void onStopTrackingTouch(SeekBar s) {
                prefs.edit().putInt("linePct", linePct).apply();
                render();
            }
        });
        box.addView(lineSeek);

        box.addView(check(L("打字机模式", "Typewriter Mode"), typewriter, v -> {
            typewriter = ((CheckBox) v).isChecked();
            prefs.edit().putBoolean("typewriter", typewriter).apply();
            render();
        }));
        box.addView(check(L("专注模式", "Focus Mode"), focusMode, v -> setFocus(((CheckBox) v).isChecked())));
        landscapeBox = check(L("横屏模式（手动切换，不随重力旋转）", "Landscape (manual, no sensor)"), landscapeMode,
            v -> setLandscapeMode(!landscapeMode));
        box.addView(landscapeBox);
        box.addView(check(L("代码行号", "Code Line Numbers"), lineNumbers, v -> {
            lineNumbers = ((CheckBox) v).isChecked();
            prefs.edit().putBoolean("codeBlockLineNumbers", lineNumbers).apply();
            render();
        }));
        box.addView(check(L("公式/图表真渲染（KaTeX/Mermaid）", "KaTeX/Mermaid Rendering"), richRender, v -> {
            richRender = ((CheckBox) v).isChecked();
            prefs.edit().putBoolean("richRender", richRender).apply();
            render();
        }));
        box.addView(check(L("自动保存", "Auto Save"), autoSave, v -> {
            autoSave = ((CheckBox) v).isChecked();
            prefs.edit().putBoolean("autoSave", autoSave).apply();
            status(autoSave
                ? L("自动保存已开（需文件有写授权，每 5 秒检查）", "Auto save on")
                : L("自动保存已关", "Auto save off"));
        }));

        TextView langLabel = new TextView(this);
        langLabel.setText(L("界面语言", "Language"));
        langLabel.setTextSize(15);
        langLabel.setPadding(0, dp(12), 0, 0);
        panelTitles.add(langLabel);
        box.addView(langLabel);
        LinearLayout langRow = new LinearLayout(this);
        langRow.setOrientation(LinearLayout.HORIZONTAL);
        langRow.addView(btn("简体中文", v -> setLanguage(false)),
            new LinearLayout.LayoutParams(0, dp(52), 1f));
        langRow.addView(btn("English", v -> setLanguage(true)),
            new LinearLayout.LayoutParams(0, dp(52), 1f));
        box.addView(langRow);

        TextView fileLabel = new TextView(this);
        fileLabel.setText(L("文件", "File"));
        fileLabel.setTextSize(15);
        fileLabel.setPadding(0, dp(12), 0, 0);
        panelTitles.add(fileLabel);
        box.addView(fileLabel);
        box.addView(btn(L("打开 Markdown 文件…", "Open File…"), v -> openPicker()));
        box.addView(btn(L("新建文档", "New Document"), v -> newDoc()));
        box.addView(btn(L("保存", "Save"), v -> save(false)));
        box.addView(btn(L("另存为…", "Save As…"), v -> save(true)));
        box.addView(btn(L("导出为 HTML…", "Export as HTML…"), v -> exportDoc(REQ_CREATE_HTML)));
        box.addView(btn(L("导出为 Markdown…", "Export as Markdown…"), v -> exportDoc(REQ_CREATE_MD)));
        box.addView(btn(L("导出为纯文本…", "Export as Text…"), v -> exportDoc(REQ_CREATE_TXT)));
        box.addView(btn(L("打印 / 存为 PDF", "Print / Save as PDF"), v -> printPdf()));
        box.addView(btn(L("分享本文档", "Share"), v -> shareDoc()));
        box.addView(btn(L("回到示例文档", "Sample Document"), v -> loadAssetDemo()));

        aboutView = new TextView(this);
        aboutView.setTextSize(12);
        aboutView.setPadding(0, dp(14), 0, 0);
        box.addView(aboutView);
        sv.addView(box);
        p.addView(sv, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        return p;
    }

    private LinearLayout buildEditorPanel() {
        LinearLayout p = panelBase(Gravity.TOP, 0);
        p.setLayoutParams(new FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        LinearLayout bar = new LinearLayout(this);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        bar.addView(btn(L("完成", "Done"), v -> toggleEditor()));
        bar.addView(btn(L("保存", "Save"), v -> { syncEditor(); save(false); }));
        bar.addView(btn(L("撤销", "Undo"), v -> undo()));
        bar.addView(btn(L("重做", "Redo"), v -> redo()));
        p.addView(bar);
        LinearLayout fmt = new LinearLayout(this);
        fmt.setOrientation(LinearLayout.HORIZONTAL);
        fmt.addView(btn("B", v -> wrapSelection("**", "**")));
        fmt.addView(btn("I", v -> wrapSelection("*", "*")));
        fmt.addView(btn("S", v -> wrapSelection("~~", "~~")));
        fmt.addView(btn(L("代码", "Code"), v -> wrapSelection("`", "`")));
        fmt.addView(btn("H2", v -> wrapSelection("## ", "")));
        fmt.addView(btn(L("引用", "Quote"), v -> wrapSelection("> ", "")));
        fmt.addView(btn(L("链接", "Link"), v -> wrapSelection("[", "](https://)")));
        p.addView(fmt);
        editor = new EditText(this);
        editor.setTypeface(Typeface.MONOSPACE);
        editor.setTextSize(15);
        editor.setGravity(Gravity.TOP | Gravity.START);
        editor.setPadding(dp(16), dp(12), dp(16), dp(12));
        editor.setBackgroundColor(Color.TRANSPARENT);
        editor.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int a, int b, int c) {}
            @Override public void onTextChanged(CharSequence s, int a, int b, int c) {}
            @Override public void afterTextChanged(Editable s) {
                handler.removeCallbacks(snapshotTick);
                handler.postDelayed(snapshotTick, 900);
                updateTitleDirty();
            }
        });
        p.addView(editor, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        return p;
    }

    private final Runnable snapshotTick = () -> {
        if (!editorOpen) return;
        String now = editor.getText().toString();
        if (!now.equals(lastSnapshot)) {
            pushUndo(lastSnapshot);
            lastSnapshot = now;
        }
    };

    private void selectTab(int idx) {
        activeTab = idx;
        tocPanel.setVisibility(idx == TAB_TOC ? View.VISIBLE : View.GONE);
        searchPanel.setVisibility(idx == TAB_SEARCH ? View.VISIBLE : View.GONE);
        recentPanel.setVisibility(idx == TAB_RECENT ? View.VISIBLE : View.GONE);
        settingsPanel.setVisibility(idx == TAB_SETTINGS ? View.VISIBLE : View.GONE);
        if (idx == TAB_RECENT) buildRecent();
        applyChrome();
        if (idx == TAB_SEARCH) searchBox.requestFocus();
    }

    private void applyChrome() {
        int t = themeIdx();
        int panel = Themes.PANEL[t], text = Themes.TEXT[t], accent = Themes.ACCENT[t];
        topBar.setBackgroundColor(panel);
        bottomBar.setBackgroundColor(panel);
        statusView.setBackgroundColor(panel);
        titleView.setTextColor(text);
        statusView.setTextColor(Themes.MUTED[t]);
        tocPanel.setBackgroundColor(panel);
        recentPanel.setBackgroundColor(panel);
        searchPanel.setBackgroundColor(panel);
        settingsPanel.setBackgroundColor(panel);
        editorPanel.setBackgroundColor(Themes.BG[t]);
        editor.setTextColor(text);
        editor.setHintTextColor(Themes.MUTED[t]);
        for (TextView tv : panelTitles) tv.setTextColor(text);
        for (int i = 0; i < navBtns.length; i++) {
            navBtns[i].setTextColor(i == activeTab ? accent : text);
            navBtns[i].setTypeface(i == activeTab ? Typeface.DEFAULT_BOLD : Typeface.DEFAULT);
        }
        editBtn.setTextColor(accent);
        if (rotateBtn != null) rotateBtn.setTextColor(accent);
        updateRotateLabel();
        focusExitBtn.setTextColor(accent);
        focusExitBtn.setBackgroundColor(panel);
        themeLabel.setText(L("主题：", "Theme: ") + Themes.NAME[t]
            + (followSystem ? L("（跟随系统）", " (system)") : ""));
        themeLabel.setTextColor(text);
        for (int i = 0; i < themeBtns.size(); i++) {
            Button b = themeBtns.get(i);
            b.setBackgroundColor(Themes.BG[i]);
            b.setTextColor(Themes.TEXT[i]);
            b.setText((i == t ? "● " : "") + Themes.NAME[i]);
            b.setTypeface(i == t ? Typeface.DEFAULT_BOLD : Typeface.DEFAULT);
        }
        fontLabel.setText(L("字号：", "Font Size: ") + fontPct + "%");
        fontLabel.setTextColor(text);
        lineLabel.setText(L("行高：", "Line Height: ") + (linePct / 100f));
        lineLabel.setTextColor(text);
        searchBox.setTextColor(text);
        replaceBox.setTextColor(text);
        searchInfo.setTextColor(text);
        for (CheckBox c : settingBoxes) c.setTextColor(text);
        aboutView.setTextColor(Themes.MUTED[t]);
        aboutView.setText(aboutText());
        getWindow().setStatusBarColor(panel);
        getWindow().setNavigationBarColor(panel);
        boolean focus = focusMode && !editorOpen;
        topBar.setVisibility(focus ? View.GONE : View.VISIBLE);
        bottomBar.setVisibility(focus ? View.GONE : View.VISIBLE);
        statusView.setVisibility(focus ? View.GONE : View.VISIBLE);
        focusExitBtn.setVisibility(focus ? View.VISIBLE : View.GONE);
    }

    private String aboutText() {
        String core = NativeCore.LOADED ? NativeCore.version()
            : L("Rust 内核加载失败：", "Rust core failed: ") + NativeCore.LOAD_ERROR;
        return L("内核：", "Core: ") + core + "\n"
            + L("主题与桌面同表（", "Themes synced with desktop (") + Themes.ID.length
            + L(" 套）· 零权限，文件经系统选择器打开\n", ") · zero permissions\n")
            + L("公式 KaTeX / 图表 Mermaid 离线资源与桌面 Web 层同版本",
                "KaTeX/Mermaid offline assets, same versions as desktop");
    }

    private void selectTheme(int idx) {
        themeId = Themes.ID[idx];
        if (Themes.DARK[idx]) darkThemeId = themeId; else lightThemeId = themeId;
        prefs.edit().putString("theme", themeId)
            .putString("lightModeTheme", lightThemeId)
            .putString("darkModeTheme", darkThemeId).apply();
        applyChrome();
        render();
    }

    private void setFont(int pct) {
        fontPct = Math.max(70, Math.min(160, pct));
        prefs.edit().putInt("fontPct", fontPct).apply();
        applyChrome();
        render();
    }

    private void setFocus(boolean on) {
        focusMode = on;
        prefs.edit().putBoolean("focusMode", on).apply();
        if (on) selectTab(TAB_READ);
        applyChrome();
    }

    private void setLanguage(boolean english) {
        if (en == english) return;
        syncEditor();
        editorOpen = false; // 重建界面后编辑层关闭，避免空编辑器覆盖正文
        en = english;
        prefs.edit().putString("language", en ? "en" : "zh").apply();
        buildUi();
        applyChrome();
        render();
        selectTab(TAB_SETTINGS);
    }

    // ---------- 文档打开 / 保存 / 导出 ----------
    private void openPicker() {
        Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        i.addCategory(Intent.CATEGORY_OPENABLE);
        i.setType("*/*");
        i.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{
            "text/markdown", "text/x-markdown", "text/plain", "text/*"});
        i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION
            | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
            | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
        try {
            startActivityForResult(i, REQ_OPEN);
        } catch (Exception e) {
            Log.e("MarkTextReader", "打开文件选择器失败", e);
            toast(L("打开文件选择器失败：", "Picker failed: ") + e.getMessage());
        }
    }

    @Override
    protected void onActivityResult(int req, int res, Intent data) {
        super.onActivityResult(req, res, data);
        if (res != RESULT_OK || data == null || data.getData() == null) return;
        Uri uri = data.getData();
        if (req == REQ_OPEN) {
            boolean persisted = takePersisted(uri, true);
            openUri(uri, true, persisted);
        } else if (req == REQ_SAVE_AS) {
            takePersisted(uri, true);
            currentUri = uri;
            docName = queryName(uri);
            saveTo(uri, true);
            addRecent(uri, docName);
        } else if (req >= REQ_CREATE_MD && req <= REQ_CREATE_TXT) {
            if (pendingExport != null) {
                writeUri(uri, pendingExport,
                    L("导出成功：", "Exported: ") + queryName(uri));
                pendingExport = null;
            }
        }
    }

    private boolean takePersisted(Uri uri, boolean write) {
        try {
            getContentResolver().takePersistableUriPermission(uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION
                    | (write ? Intent.FLAG_GRANT_WRITE_URI_PERMISSION : 0));
            return true;
        } catch (Exception e) {
            Log.w("MarkTextReader", "持久化 URI 授权失败，尝试只读", e);
            try {
                getContentResolver().takePersistableUriPermission(
                    uri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
                return true;
            } catch (Exception e2) {
                Log.w("MarkTextReader", "只读持久化也失败（下次需重选）", e2);
                return false;
            }
        }
    }

    private boolean hasPersisted(Uri uri, boolean write) {
        for (android.content.UriPermission p : getContentResolver().getPersistedUriPermissions()) {
            if (p.getUri().equals(uri) && (write ? p.isWritePermission() : p.isReadPermission())) {
                return true;
            }
        }
        return false;
    }

    private boolean handleIntent(Intent intent) {
        if (intent == null) return false;
        String action = intent.getAction();
        if (Intent.ACTION_VIEW.equals(action) && intent.getData() != null) {
            return openUri(intent.getData(), true, takePersisted(intent.getData(), false));
        }
        if (Intent.ACTION_SEND.equals(action)) {
            Uri stream = intent.getParcelableExtra(Intent.EXTRA_STREAM);
            if (stream != null) return openUri(stream, true, takePersisted(stream, false));
            String text = intent.getStringExtra(Intent.EXTRA_TEXT);
            if (text != null && !text.isEmpty()) {
                setDocument(text, L("分享的文本", "Shared Text"), null);
                return true;
            }
        }
        return false;
    }

    private void setDocument(String src, String name, Uri uri) {
        markdown = src;
        savedSource = src;
        lastSnapshot = src;
        docName = name;
        currentUri = uri;
        undoStack.clear();
        redoStack.clear();
        if (editorOpen) editor.setText(src);
        render();
        selectTab(TAB_READ);
    }

    private boolean openUri(Uri uri, boolean toastOnFail, boolean persisted) {
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            if (in == null) throw new IllegalStateException("无法打开输入流");
            String src = readAll(in);
            String name = queryName(uri);
            if (persisted) {
                prefs.edit().putString("lastUri", uri.toString()).apply();
                addRecent(uri, name);
            }
            setDocument(src, name, uri);
            if (src.length() > 2_000_000) {
                status(L("大文档（", "Large document (") + (src.length() / 1024) + " KB）· " + name);
            }
            return true;
        } catch (Exception e) {
            Log.e("MarkTextReader", "打开文档失败 " + uri, e);
            status(L("打开失败：", "Open failed: ") + e.getMessage());
            if (toastOnFail) toast(L("打开失败：", "Open failed: ") + e.getMessage());
            return false;
        }
    }

    private String queryName(Uri uri) {
        try (Cursor c = getContentResolver().query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0 && c.getString(idx) != null) return c.getString(idx);
            }
        } catch (Exception e) {
            Log.w("MarkTextReader", "查询文件名失败", e);
        }
        String seg = uri.getLastPathSegment();
        return seg != null ? seg : L("未命名文档", "Untitled");
    }

    /** 读字节后交内核 decode_bytes 解码（UTF-8/BOM/UTF-16/GBK），兜底才用 UTF-8。 */
    private String readAll(InputStream in) throws Exception {
        ByteArrayOutputStream buf = new ByteArrayOutputStream();
        byte[] chunk = new byte[8192];
        int n;
        while ((n = in.read(chunk)) > 0) {
            buf.write(chunk, 0, n);
            if (buf.size() > 33 * 1024 * 1024) {
                throw new IllegalStateException(L("文件过大（>32 MB）", "File too large (>32 MB)"));
            }
        }
        byte[] bytes = buf.toByteArray();
        return NativeCore.LOADED ? NativeCore.decode(bytes)
            : new String(bytes, StandardCharsets.UTF_8);
    }

    private void loadAssetDemo() {
        try (InputStream in = getAssets().open("demo.md")) {
            setDocument(readAll(in), L("示例文档", "Sample"), null);
        } catch (Exception e) {
            Log.e("MarkTextReader", "加载示例文档失败", e);
            setDocument("# MarkText 阅读器\n\n示例文档加载失败：" + e.getMessage(),
                L("示例文档", "Sample"), null);
        }
    }

    private void newDoc() {
        setDocument(L("# 未命名\n\n", "# Untitled\n\n"),
            L("未命名.md", "untitled.md"), null);
        status(L("新建文档（未保存）", "New document (unsaved)"));
    }

    private String currentSource() {
        return editorOpen ? editor.getText().toString() : markdown;
    }

    private boolean isDirty() {
        return !currentSource().equals(savedSource);
    }

    private void syncEditor() {
        if (editorOpen) markdown = editor.getText().toString();
    }

    private void save(boolean saveAs) {
        syncEditor();
        if (!saveAs && currentUri != null && hasPersisted(currentUri, true)) {
            saveTo(currentUri, true);
            return;
        }
        if (!saveAs && currentUri != null) {
            toast(L("原文件无写授权，改为另存为", "No write permission, Save As instead"));
        }
        Intent i = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        i.addCategory(Intent.CATEGORY_OPENABLE);
        i.setType("text/markdown");
        i.putExtra(Intent.EXTRA_TITLE, docName.endsWith(".md") ? docName : docName + ".md");
        i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION
            | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
            | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
        try {
            startActivityForResult(i, REQ_SAVE_AS);
        } catch (Exception e) {
            Log.e("MarkTextReader", "另存为失败", e);
            toast(L("另存为失败：", "Save As failed: ") + e.getMessage());
        }
    }

    private void saveTo(Uri uri, boolean toastOk) {
        syncEditor();
        if (writeUri(uri, markdown, null)) {
            savedSource = markdown;
            updateTitleDirty();
            status(L("已保存 · ", "Saved · ") + docName);
            if (toastOk) toast(L("已保存", "Saved"));
        }
    }

    private boolean writeUri(Uri uri, String content, String okMsg) {
        try (OutputStream out = getContentResolver().openOutputStream(uri, "wt")) {
            if (out == null) throw new IllegalStateException("无法打开输出流");
            out.write(content.getBytes(StandardCharsets.UTF_8));
            if (okMsg != null) {
                status(okMsg);
                toast(okMsg);
            }
            return true;
        } catch (Exception e) {
            Log.e("MarkTextReader", "写入失败 " + uri, e);
            status(L("写入失败：", "Write failed: ") + e.getMessage());
            toast(L("写入失败：", "Write failed: ") + e.getMessage());
            return false;
        }
    }

    private void exportDoc(int req) {
        syncEditor();
        String base = docName.replaceAll("\\.(md|markdown|txt)$", "");
        String mime, title;
        if (req == REQ_CREATE_HTML) {
            mime = "text/html";
            title = base + ".html";
            pendingExport = NativeCore.LOADED
                ? NativeCore.exportHtml(markdown, themeIdx(), fontPct)
                : Fallback.render(markdown, themeIdx(), fontPct, linePct);
        } else if (req == REQ_CREATE_MD) {
            mime = "text/markdown";
            title = base + ".md";
            pendingExport = NativeCore.LOADED ? NativeCore.exportMarkdown(markdown) : markdown;
        } else {
            mime = "text/plain";
            title = base + ".txt";
            pendingExport = NativeCore.LOADED ? NativeCore.exportText(markdown) : markdown;
        }
        if (pendingExport.startsWith("ERROR")) {
            status(L("导出失败：", "Export failed: ") + pendingExport);
            toast(pendingExport);
            pendingExport = null;
            return;
        }
        Intent i = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        i.addCategory(Intent.CATEGORY_OPENABLE);
        i.setType(mime);
        i.putExtra(Intent.EXTRA_TITLE, title);
        try {
            startActivityForResult(i, req);
        } catch (Exception e) {
            Log.e("MarkTextReader", "导出失败", e);
            toast(L("导出失败：", "Export failed: ") + e.getMessage());
            pendingExport = null;
        }
    }

    private void printPdf() {
        try {
            PrintManager pm = (PrintManager) getSystemService(PRINT_SERVICE);
            pm.print(docName, web.createPrintDocumentAdapter(docName), null);
        } catch (Exception e) {
            Log.e("MarkTextReader", "打印失败", e);
            toast(L("打印失败：", "Print failed: ") + e.getMessage());
        }
    }

    private void shareDoc() {
        syncEditor();
        Intent i = new Intent(Intent.ACTION_SEND);
        i.setType("text/markdown");
        i.putExtra(Intent.EXTRA_SUBJECT, docName);
        i.putExtra(Intent.EXTRA_TEXT, markdown);
        try {
            startActivity(Intent.createChooser(i, L("分享本文档", "Share")));
        } catch (Exception e) {
            Log.e("MarkTextReader", "分享失败", e);
            toast(L("分享失败：", "Share failed: ") + e.getMessage());
        }
    }

    // ---------- 最近文件 ----------
    private void addRecent(Uri uri, String name) {
        List<String[]> rows = recentRows();
        rows.removeIf(r -> r[0].equals(uri.toString()));
        rows.add(0, new String[]{uri.toString(), name});
        while (rows.size() > 15) rows.remove(rows.size() - 1);
        StringBuilder sb = new StringBuilder();
        for (String[] r : rows) {
            sb.append(r[0]).append('\t').append(r[1].replace('\t', ' ')).append('\n');
        }
        prefs.edit().putString("recent", sb.toString()).apply();
    }

    private List<String[]> recentRows() {
        List<String[]> rows = new ArrayList<>();
        String raw = prefs.getString("recent", "");
        for (String line : raw.split("\n")) {
            String[] parts = line.split("\t", -1);
            if (parts.length >= 2 && !parts[0].isEmpty()) rows.add(parts);
        }
        return rows;
    }

    private void buildRecent() {
        recentList.removeAllViews();
        List<String[]> rows = recentRows();
        int t = themeIdx();
        if (rows.isEmpty()) {
            TextView empty = new TextView(this);
            empty.setText(L("暂无最近文件", "No recent files"));
            empty.setTextColor(Themes.MUTED[t]);
            empty.setPadding(dp(18), dp(12), dp(18), dp(12));
            recentList.addView(empty);
            return;
        }
        for (String[] r : rows) {
            TextView item = new TextView(this);
            item.setText(r[1]);
            item.setTextSize(15);
            item.setTextColor(Themes.TEXT[t]);
            item.setMinHeight(dp(52));
            item.setGravity(Gravity.CENTER_VERTICAL);
            item.setPadding(dp(18), dp(8), dp(18), dp(8));
            item.setOnClickListener(v -> openUri(Uri.parse(r[0]), true, true));
            recentList.addView(item);
        }
    }

    // ---------- 编辑 ----------
    private void toggleEditor() {
        if (editorOpen) {
            syncEditor();
            editorOpen = false;
            editorPanel.setVisibility(View.GONE);
            editBtn.setText(L("编辑", "Edit"));
            render();
            applyChrome();
        } else {
            editorOpen = true;
            editor.setText(markdown);
            lastSnapshot = markdown;
            editorPanel.setVisibility(View.VISIBLE);
            editBtn.setText(L("阅读", "Read"));
            selectTab(TAB_READ);
            applyChrome();
            editor.requestFocus();
        }
    }

    private void pushUndo(String snapshot) {
        undoStack.push(snapshot);
        while (undoStack.size() > 100) undoStack.removeLast();
        redoStack.clear();
    }

    private void undo() {
        if (undoStack.isEmpty()) {
            status(L("没有可撤销的修改", "Nothing to undo"));
            return;
        }
        redoStack.push(currentSource());
        String prev = undoStack.pop();
        lastSnapshot = prev;
        if (editorOpen) {
            editor.setText(prev);
            editor.setSelection(Math.max(0, Math.min(prev.length(), editor.getSelectionStart())));
        } else {
            markdown = prev;
            render();
        }
        updateTitleDirty();
    }

    private void redo() {
        if (redoStack.isEmpty()) {
            status(L("没有可重做的修改", "Nothing to redo"));
            return;
        }
        undoStack.push(currentSource());
        String next = redoStack.pop();
        lastSnapshot = next;
        if (editorOpen) {
            editor.setText(next);
        } else {
            markdown = next;
            render();
        }
        updateTitleDirty();
    }

    private void wrapSelection(String before, String after) {
        if (!editorOpen) return;
        pushUndo(editor.getText().toString());
        int start = Math.max(0, editor.getSelectionStart());
        int end = Math.max(start, editor.getSelectionEnd());
        Editable text = editor.getText();
        String selected = text.subSequence(start, end).toString();
        text.replace(start, end, before + selected + after);
        int cursor = start + before.length() + selected.length();
        editor.setSelection(Math.min(cursor, text.length()));
        lastSnapshot = text.toString();
    }

    private void updateTitleDirty() {
        String title = titleView.getText().toString().replaceFirst("^● ", "");
        titleView.setText((isDirty() ? "● " : "") + title);
    }

    // ---------- 渲染 / 目录 / 搜索 ----------
    private void render() {
        long t0 = System.nanoTime();
        String html;
        String infoLine;
        int t = themeIdx();
        int flags = (typewriter ? NativeCore.FLAG_TYPEWRITER : 0)
            | (richRender ? NativeCore.FLAG_RICH : 0)
            | (lineNumbers ? NativeCore.FLAG_LINE_NUMBERS : 0);
        if (NativeCore.LOADED) {
            html = NativeCore.renderEx(markdown, t, fontPct, linePct, flags);
            String[] info = NativeCore.infoEx(markdown).split("\t", -1);
            if (info.length > 0 && "ERROR".equals(info[0])) {
                titleView.setText(docName);
                infoLine = "⚠ " + (info.length > 1 ? info[1] : "内核错误") + " · " + docName;
                buildToc("");
            } else {
                String docTitle = info.length > 0 && !info[0].isEmpty() ? info[0] : docName;
                titleView.setText(docTitle);
                infoLine = L("Rust 内核 arm64 · ", "Rust core arm64 · ") + docName + " · "
                    + (info.length > 1 ? info[1] : "?") + L(" 字 · ", " words · ")
                    + (info.length > 3 ? info[3] : "?") + L(" 字符 · ", " chars · ")
                    + (info.length > 2 ? info[2] : "?") + L(" 段", " paras");
                buildToc(NativeCore.toc(markdown));
            }
        } else {
            html = Fallback.render(markdown, t, fontPct, linePct);
            titleView.setText(docName);
            infoLine = L("⚠ Rust 内核加载失败（", "⚠ Rust core failed (") + NativeCore.LOAD_ERROR
                + L("），Java 兜底渲染 · ", "), Java fallback · ") + docName;
            buildToc(Fallback.toc(markdown));
        }
        web.loadDataWithBaseURL("file:///android_asset/", html, "text/html", "utf-8", null);
        long ms = (System.nanoTime() - t0) / 1_000_000;
        status(infoLine + L(" · 渲染 ", " · ") + ms + "ms");
        updateTitleDirty();
    }

    private void buildToc(String tocText) {
        tocList.removeAllViews();
        int t = themeIdx();
        List<String[]> rows = new ArrayList<>();
        for (String line : tocText.split("\n")) {
            if (line.isEmpty() || line.startsWith("ERROR")) continue;
            String[] parts = line.split("\t", -1);
            if (parts.length >= 3) rows.add(parts);
        }
        if (rows.isEmpty()) {
            TextView empty = new TextView(this);
            empty.setText(L("本文没有标题", "No headings"));
            empty.setTextColor(Themes.MUTED[t]);
            empty.setPadding(dp(18), dp(12), dp(18), dp(12));
            tocList.addView(empty);
            return;
        }
        for (String[] parts : rows) {
            int level = 1;
            try { level = Integer.parseInt(parts[0]); }
            catch (NumberFormatException e) { Log.w("MarkTextReader", "目录级别解析失败", e); }
            final String slug = parts[1];
            TextView item = new TextView(this);
            item.setText(parts[2]);
            item.setTextSize(level == 1 ? 16 : 14);
            item.setTypeface(level == 1 ? Typeface.DEFAULT_BOLD : Typeface.DEFAULT);
            item.setTextColor(Themes.TEXT[t]);
            item.setMinHeight(dp(48));
            item.setGravity(Gravity.CENTER_VERTICAL);
            item.setPadding(dp(14 + (level - 1) * 16), dp(8), dp(14), dp(8));
            item.setOnClickListener(v -> {
                selectTab(TAB_READ);
                web.evaluateJavascript(
                    "window.__jump && window.__jump(" + jsString(slug) + ")", null);
            });
            tocList.addView(item);
        }
    }

    private String jsString(String s) {
        return "'" + s.replace("\\", "\\\\")
            .replace("'", "\\'")
            .replace("\n", "\\n")
            .replace("\r", "\\r")
            .replace("\u2028", "\\u2028")
            .replace("\u2029", "\\u2029")
            .replace("</", "<\\/") + "'";
    }

    /** 查找/替换引擎：语义对齐桌面 search.rs（普通字面量/正则/全词/大小写，
     * 普通模式替换串 $ 为字面量，正则模式支持 $1 捕获组）。 */
    private Pattern compileSearch(String q) throws PatternSyntaxException {
        String pat = searchRegex ? q : Pattern.quote(q);
        if (searchWhole) pat = "\\b(?:" + pat + ")\\b";
        int flags = Pattern.MULTILINE
            | (searchCase ? 0 : Pattern.CASE_INSENSITIVE | Pattern.UNICODE_CASE);
        return Pattern.compile(pat, flags);
    }

    private void doSearch() {
        String q = searchBox.getText().toString();
        if (q.isEmpty()) {
            searchInfo.setText(L("请输入搜索词", "Enter a search term"));
            return;
        }
        try {
            Matcher m = compileSearch(q).matcher(currentSource());
            int n = 0;
            while (m.find()) n++;
            String kernel = "";
            if (NativeCore.LOADED && !searchRegex && !searchWhole) {
                String[] parts = NativeCore.searchEx(markdown, q, searchCase ? 1 : 0).split("\t", -1);
                if (parts.length > 1 && "OK".equals(parts[0])) {
                    kernel = L("（内核正文命中 ", " (core text hits ") + parts[1] + L(" 处）", ")");
                } else if (parts.length > 2 && "ERROR".equals(parts[0])) {
                    kernel = L("（内核搜索失败：", " (core search failed: ") + parts[2] + "）";
                }
            }
            searchInfo.setText(n == 0
                ? L("未找到结果。", "No results found.")
                : L("源码命中 ", "Source hits ") + n + L(" 处", "") + kernel
                    + L("，定位中…", ", locating…"));
        } catch (PatternSyntaxException e) {
            Log.w("MarkTextReader", "正则不合法", e);
            searchInfo.setText(L("正则不合法：", "Invalid regex: ") + e.getDescription());
            return;
        }
        selectTab(TAB_READ);
        searchPanel.setVisibility(View.VISIBLE); // 保持搜索条可见以便上下翻
        if (!searchRegex) web.findAllAsync(q);
    }

    private void doReplace(boolean all) {
        String q = searchBox.getText().toString();
        if (q.isEmpty()) {
            searchInfo.setText(L("请输入搜索词", "Enter a search term"));
            return;
        }
        syncEditor();
        try {
            Matcher m = compileSearch(q).matcher(markdown);
            String repl = replaceBox.getText().toString();
            StringBuffer sb = new StringBuffer();
            int n = 0;
            while (m.find()) {
                m.appendReplacement(sb, searchRegex ? repl : Matcher.quoteReplacement(repl));
                n++;
                if (!all) break;
            }
            if (n == 0) {
                searchInfo.setText(L("未找到结果。", "No results found."));
                return;
            }
            m.appendTail(sb);
            pushUndo(markdown);
            markdown = sb.toString();
            lastSnapshot = markdown;
            if (editorOpen) editor.setText(markdown);
            render();
            searchInfo.setText(L("已替换 ", "Replaced ") + n + L(" 处（未保存）", " (unsaved)"));
        } catch (PatternSyntaxException e) {
            Log.w("MarkTextReader", "正则不合法", e);
            searchInfo.setText(L("正则不合法：", "Invalid regex: ") + e.getDescription());
        } catch (IndexOutOfBoundsException | IllegalArgumentException e) {
            Log.w("MarkTextReader", "替换引用不合法", e);
            searchInfo.setText(L("替换引用不合法：", "Invalid replacement: ") + e.getMessage());
        }
    }

    private void status(String s) { statusView.setText(s); }
    private void toast(String s) { Toast.makeText(this, s, Toast.LENGTH_LONG).show(); }

    @Override
    public void onBackPressed() {
        if (editorOpen) { toggleEditor(); return; }
        if (focusMode) { setFocus(false); return; }
        if (activeTab != TAB_READ) { selectTab(TAB_READ); return; }
        if (web.canGoBack()) { web.goBack(); return; }
        super.onBackPressed();
    }
}
