package com.marktext.reader;

import android.util.Log;

/** Rust reader-core 的 JNI 入口（接口 v2，与 crates/android-jni 一一对应，
 * sync.sh 校验一致性）。加载失败不静默：记录原因，UI 状态行明示并走 Java 兜底。 */
public final class NativeCore {
    public static final boolean LOADED;
    public static final String LOAD_ERROR;

    // renderEx flags，与 Rust 侧常量一致
    public static final int FLAG_TYPEWRITER = 1;
    public static final int FLAG_RICH = 2;        // KaTeX + Mermaid（assets 本地资源）
    public static final int FLAG_LINE_NUMBERS = 4;

    static {
        boolean ok = false;
        String err = "";
        try {
            System.loadLibrary("reader_core_jni");
            ok = true;
        } catch (Throwable t) {
            err = t.getClass().getSimpleName() + ": " + t.getMessage();
            Log.e("MarkTextReader", "Rust 内核 .so 加载失败", t);
        }
        LOADED = ok;
        LOAD_ERROR = err;
    }

    private NativeCore() {}

    /** 内核/JNI 版本与主题数，如 "reader-core (Rust) jni-api 2 / android-jni 0.2.0 / themes 33" */
    public static native String version();
    /** 每行 id\tname\tdark(0/1)，与 Java Themes 表同源生成，运行时核对数量 */
    public static native String themes();
    /** 文件字节 -> 文本（内核 decode_bytes：UTF-8/BOM/UTF-16/GBK 回退） */
    public static native String decode(byte[] bytes);
    /** v1 兼容：theme 为旧四主题下标（0浅 1深 2护眼 3Nord） */
    public static native String render(String md, int theme, int fontPct);
    /** v2：theme 为 Themes 下标（与桌面 33 套同序），linePct 行高百分比，flags 见上 */
    public static native String renderEx(String md, int theme, int fontPct, int linePct, int flags);
    /** 导出独立 HTML（不引用 APK assets，公式/图表保留源码） */
    public static native String exportHtml(String md, int theme, int fontPct);
    /** Markdown 回导出（内核 to_markdown，语义 round-trip） */
    public static native String exportMarkdown(String md);
    /** 纯文本导出（内核 to_text） */
    public static native String exportText(String md);
    /** 每行 level\tslug\ttitle；失败时首行 ERROR\t原因 */
    public static native String toc(String md);
    /** title\t字数\t块数 */
    public static native String info(String md);
    /** title\t字数\t块数\t字符数\t目录条目\t脚注数 */
    public static native String infoEx(String md);
    /** 结构化返回："OK\t命中数" 或 "ERROR\t错误码\t原因"（不区分大小写） */
    public static native String search(String md, String query);
    /** 结构化返回："OK\t命中数\t块下标,块下标,..." 或 "ERROR\t错误码\t原因"，
     * caseSensitive 非 0 为区分大小写 */
    public static native String searchEx(String md, String query, int caseSensitive);
}
