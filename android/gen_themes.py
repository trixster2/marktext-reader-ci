#!/usr/bin/env python3
"""从桌面 gui 主题表生成安卓双端主题表（JNI Rust + Java），保证与桌面同步。

源（只读，优先新版）：marktext-reader/crates/gui/src/themes.rs
回退（旧版 12 套）：  marktext-reader/crates/gui/src/main.rs 的 THEMES
产物（勿手改，sync.sh 重新生成）：
  marktext-reader/crates/android-jni/src/themes.inc.rs
  android-env/apps/marktext-reader/src/com/marktext/reader/Themes.java
只在内容变化时写文件，避免无谓 mtime 抖动触发重编。
"""
import re
import sys
from pathlib import Path

HOME = Path.home()
GUI = HOME / "workspace/marktext-reader/crates/gui/src"
RUST_OUT = HOME / "workspace/marktext-reader/crates/android-jni/src/themes.inc.rs"
JAVA_OUT = Path(__file__).resolve().parent / "src/com/marktext/reader/Themes.java"
FIELDS = ["bg", "panel", "text", "muted", "accent", "code_bg", "border", "heading", "selection"]


def parse_themes_rs(text):
    themes = []
    for line in text.splitlines():
        if "Palette {" not in line or "id:" not in line:
            continue
        m = re.search(r'id:\s*"([^"]+)",\s*name:\s*"([^"]+)",\s*dark:\s*(true|false)', line)
        if not m:
            continue
        t = {"id": m.group(1), "name": m.group(2), "dark": m.group(3) == "true"}
        ok = True
        for f in FIELDS:
            fm = re.search(rf"\b{f}:\s*rgb\((\d+),(\d+),(\d+)\)", line)
            if not fm:
                ok = False
                break
            t[f] = tuple(int(x) for x in fm.groups())
        if ok:
            themes.append(t)
    return themes


def parse_main_rs(text):
    """旧版 main.rs：Palette { name, dark, bg, panel, text, muted, accent, code_bg, border }"""
    themes = []
    for line in text.splitlines():
        if "Palette {" not in line or "name:" not in line:
            continue
        m = re.search(r'name:\s*"([^"]+)",\s*dark:\s*(true|false)', line)
        if not m:
            continue
        name = m.group(1)
        t = {"id": re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-"),
             "name": name, "dark": m.group(2) == "true"}
        ok = True
        for f in FIELDS[:7]:
            fm = re.search(rf"\b{f}:\s*rgb\((\d+),(\d+),(\d+)\)", line)
            if not fm:
                ok = False
                break
            t[f] = tuple(int(x) for x in fm.groups())
        if not ok:
            continue
        t["heading"] = t["text"]
        t["selection"] = t["accent"]
        themes.append(t)
    return themes


def hexs(rgb):
    return "#%02x%02x%02x" % rgb


def gen_rust(themes, src_name):
    lines = [
        "// 由 android-env/apps/marktext-reader/sync.sh + gen_themes.py 生成，勿手改。",
        f"// 源（只读）：crates/gui/src/{src_name}，共 {len(themes)} 套，与桌面同一配色。",
        "#[derive(Clone, Copy)]",
        "pub struct Theme {",
        "    pub id: &'static str, pub name: &'static str, pub dark: bool,",
        "    pub bg: &'static str, pub panel: &'static str, pub text: &'static str,",
        "    pub muted: &'static str, pub accent: &'static str, pub code_bg: &'static str,",
        "    pub border: &'static str, pub heading: &'static str, pub selection: &'static str,",
        "}",
        "pub const THEMES: &[Theme] = &[",
    ]
    for t in themes:
        cols = ", ".join(f'{f}: "{hexs(t[f])}"' for f in FIELDS)
        lines.append(
            f'    Theme {{ id: "{t["id"]}", name: "{t["name"]}", '
            f'dark: {str(t["dark"]).lower()}, {cols} }},')
    lines.append("];")
    lines.append("pub fn theme_index(id: &str) -> Option<usize> "
                 "{ THEMES.iter().position(|t| t.id == id) }")
    return "\n".join(lines) + "\n"


def gen_java(themes, src_name):
    def arr(name, typ, vals):
        body = ", ".join(vals)
        return f"    static final {typ}[] {name} = {{{body}}};"

    def argb(rgb):
        return "0xFF%02X%02X%02X" % rgb

    lines = [
        "package com.marktext.reader;",
        "",
        "/** 由 sync.sh + gen_themes.py 从桌面 gui/src/" + src_name + " 生成，勿手改。",
        f" * 共 {len(themes)} 套，与桌面同一配色；JNI 侧 themes.inc.rs 同源生成。 */",
        "final class Themes {",
        "    private Themes() {}",
        arr("ID", "String", [f'"{t["id"]}"' for t in themes]),
        arr("NAME", "String", [f'"{t["name"]}"' for t in themes]),
        arr("DARK", "boolean", [str(t["dark"]).lower() for t in themes]),
    ]
    for f in FIELDS:
        lines.append(arr(f.upper(), "int", [argb(t[f]) for t in themes]))
    lines += [
        "    static int indexOf(String id) {",
        "        for (int i = 0; i < ID.length; i++) if (ID[i].equals(id)) return i;",
        "        return 0;",
        "    }",
        "    static int firstOf(boolean dark) {",
        "        for (int i = 0; i < ID.length; i++) if (DARK[i] == dark) return i;",
        "        return 0;",
        "    }",
        "}",
    ]
    return "\n".join(lines) + "\n"


def write_if_changed(path, content):
    if path.exists() and path.read_text(encoding="utf-8") == content:
        print(f"主题表未变: {path.name}")
        return False
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    print(f"主题表已更新: {path}")
    return True


def main():
    themes_file = GUI / "themes.rs"
    if themes_file.exists():
        themes = parse_themes_rs(themes_file.read_text(encoding="utf-8"))
        src = "themes.rs"
    else:
        themes = parse_main_rs((GUI / "main.rs").read_text(encoding="utf-8"))
        src = "main.rs"
    if len(themes) < 4:
        print(f"ERROR: 只解析到 {len(themes)} 套主题，源格式可能已变，停止同步", file=sys.stderr)
        return 1
    ids = [t["id"] for t in themes]
    if len(set(ids)) != len(ids):
        print("ERROR: 主题 id 重复，停止同步", file=sys.stderr)
        return 1
    dark = sum(1 for t in themes if t["dark"])
    print(f"桌面主题 {len(themes)} 套（深 {dark} / 浅 {len(themes) - dark}），源 {src}")
    write_if_changed(RUST_OUT, gen_rust(themes, src))
    write_if_changed(JAVA_OUT, gen_java(themes, src))
    return 0


if __name__ == "__main__":
    sys.exit(main())
