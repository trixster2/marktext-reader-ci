package com.marktext.reader;

/**
 * Java 兜底渲染：仅当 Rust .so 加载失败时使用，状态行会明示「兜底渲染」及原因，
 * 不掩盖主路径。只做标题/段落/粗斜/代码块的最小转换，保阅读不断。
 * 主题配色取自同源生成的 Themes 表（与桌面 33 套一致）。
 */
final class Fallback {
    private Fallback() {}

    static String esc(String s) {
        return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
                .replace("\"", "&quot;").replace("'", "&#39;");
    }

    private static String hex(int argb) {
        return String.format("#%06x", argb & 0xFFFFFF);
    }

    static String render(String md, int theme, int fontPct, int linePct) {
        int t = Math.max(0, Math.min(theme, Themes.ID.length - 1));
        fontPct = Math.max(70, Math.min(fontPct, 160));
        linePct = Math.max(110, Math.min(linePct, 220));
        StringBuilder h = new StringBuilder();
        h.append("<!DOCTYPE html><html><head><meta charset=\"utf-8\">")
         .append("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">")
         .append("<style>body{margin:0;padding:18px 20px 96px;background:").append(hex(Themes.BG[t]))
         .append(";color:").append(hex(Themes.TEXT[t])).append(";font:")
         .append(Math.round(17f * fontPct / 100f)).append("px/")
         .append(linePct / 100f).append(" sans-serif}")
         .append("a{color:").append(hex(Themes.ACCENT[t])).append("}")
         .append("pre{overflow-x:auto;background:").append(hex(Themes.CODE_BG[t]))
         .append(";padding:12px;border-radius:10px}</style></head><body>");
        boolean inCode = false;
        for (String line : md.split("\n", -1)) {
            String s = line.trim();
            if (s.startsWith("```")) {
                h.append(inCode ? "</pre>" : "<pre>");
                inCode = !inCode;
                continue;
            }
            if (inCode) { h.append(esc(line)).append("\n"); continue; }
            if (s.isEmpty()) continue;
            if (s.startsWith("#")) {
                int lvl = 0;
                while (lvl < s.length() && s.charAt(lvl) == '#') lvl++;
                if (lvl >= 1 && lvl <= 6 && (lvl == s.length() || s.charAt(lvl) == ' ' || s.charAt(lvl) == '\t')) {
                    String title = s.substring(lvl).trim();
                    h.append("<h").append(lvl).append(" id=\"").append(esc(slug(title))).append("\">")
                     .append(esc(title)).append("</h").append(lvl).append(">");
                    continue;
                }
                h.append("<p>").append(inline(esc(s))).append("</p>");
            } else if (s.equals("---") || s.equals("***")) {
                h.append("<hr>");
            } else {
                h.append("<p>").append(inline(esc(s))).append("</p>");
            }
        }
        if (inCode) h.append("</pre>");
        h.append("<script>window.__jump=function(id){var e=document.getElementById(id);if(e)e.scrollIntoView({behavior:'smooth'})};</script>");
        h.append("</body></html>");
        return h.toString();
    }

    private static String inline(String s) {
        s = s.replaceAll("\\*\\*([^*]+)\\*\\*", "<strong>$1</strong>");
        s = s.replaceAll("\\*([^*]+)\\*", "<em>$1</em>");
        s = s.replaceAll("`([^`]+)`", "<code>$1</code>");
        return s;
    }

    static String slug(String title) {
        return title.trim().toLowerCase(java.util.Locale.ROOT).replaceAll("\\s+", "-");
    }

    static String toc(String md) {
        StringBuilder out = new StringBuilder();
        boolean inCode = false;
        for (String line : md.split("\n")) {
            String s = line.trim();
            if (s.startsWith("```")) {
                inCode = !inCode;
                continue;
            }
            if (inCode) continue;
            if (s.startsWith("#")) {
                int lvl = 0;
                while (lvl < s.length() && s.charAt(lvl) == '#') lvl++;
                if (lvl >= 1 && lvl <= 6 && (lvl == s.length() || s.charAt(lvl) == ' ' || s.charAt(lvl) == '\t')) {
                    String title = s.substring(lvl).trim();
                    out.append(lvl).append('\t').append(slug(title)).append('\t')
                       .append(title.replace('\t', ' ')).append('\n');
                }
            }
        }
        return out.toString();
    }
}
