#!/bin/bash
# MarkText 阅读器安卓同步脚本：桌面内核/主题/富渲染资源 -> 安卓 APK v2
#
# 用法:
#   ./sync.sh                     全量: 同步资源 -> JNI 单测 -> 构建 -> 验证 -> 归档 v2
#   ./sync.sh --assets-only       只同步主题表/KaTeX/Mermaid/demo/SYNC-INFO（build.sh 内部调用）
#   ./sync.sh --check             只做一致性检查（主题/JNI-Java 接口/内核指纹），不构建
#   ./sync.sh --wait-stable 60    先等桌面 core+gui 源码 60 秒无变化（等内核改进落地），再全量
#   SKIP_TEST=1 ./sync.sh         跳过 host 侧 JNI 单测
#   OUT_APK=/path/x.apk ./sync.sh 改产物路径（默认 ~/workspace/your_files/MarkText阅读器-安卓版-v2.apk）
#
# 铁律: 本脚本对桌面只读（core/gui 源码零写入）；只写 android-jni 生成表与安卓工程。
set -euo pipefail
cd "$(dirname "$0")"
APP=$(pwd)
ENV=${ANDROID_ENV:-$HOME/workspace/android-env}
DESK=$(cd .. && pwd)
OUT_APK=${OUT_APK:-$HOME/workspace/your_files/MarkText阅读器-安卓版-v2.apk}
MODE=full
WAIT_STABLE=0
while [ $# -gt 0 ]; do
  case "$1" in
    --assets-only) MODE=assets ;;
    --check) MODE=check ;;
    --wait-stable) WAIT_STABLE=${2:?--wait-stable 需要秒数}; shift ;;
    *) echo "未知参数: $1" >&2; exit 2 ;;
  esac
  shift
done

core_fingerprint() {
  (cd "$DESK" && sha256sum crates/core/src/*.rs crates/core/Cargo.toml \
     crates/android-jni/src/lib.rs crates/gui/src/themes.rs 2>/dev/null \
     || sha256sum crates/core/src/*.rs crates/core/Cargo.toml crates/android-jni/src/lib.rs)
}

if [ "$WAIT_STABLE" -gt 0 ]; then
  echo "== 等桌面源码稳定 ${WAIT_STABLE}s（core+gui+android-jni 指纹不变）"
  last=""; stable_since=$(date +%s); deadline=$(( $(date +%s) + 1800 ))
  while :; do
    cur=$( (cd "$DESK" && sha256sum crates/core/src/*.rs crates/gui/src/*.rs \
            crates/android-jni/src/lib.rs 2>/dev/null) | sha256sum | cut -d' ' -f1 )
    now=$(date +%s)
    if [ "$cur" != "$last" ]; then
      last=$cur; stable_since=$now; echo "  $(date +%H:%M:%S) 指纹变化 $cur，重新计时"
    elif [ $((now - stable_since)) -ge "$WAIT_STABLE" ]; then
      echo "  已稳定 ${WAIT_STABLE}s，指纹 $cur"; break
    fi
    [ "$now" -lt "$deadline" ] || { echo "ERROR: 等稳定超时 30 分钟" >&2; exit 1; }
    sleep 5
  done
fi

sync_assets() {
  echo "== 同步主题表（桌面 gui -> JNI themes.inc.rs + Java Themes.java）"
  python3 "$APP/gen_themes.py"

  echo "== 同步富渲染资源（KaTeX/Mermaid，与桌面 Web 层同版本，MIT）"
  local ga=$DESK/crates/gui/assets
  mkdir -p assets/fonts
  for f in katex.min.js katex.min.css mermaid.min.js LICENSE-katex.txt LICENSE-mermaid.txt; do
    [ -f "$ga/$f" ] || { echo "ERROR: 缺桌面资源 $ga/$f" >&2; exit 1; }
    cp -f "$ga/$f" "assets/$f"
  done
  cp -f "$ga"/fonts/*.woff2 assets/fonts/

  echo "== 同步示例文档（桌面 examples/demo.md + 安卓说明）"
  {
    cat "$DESK/examples/demo.md"
    cat <<'EOF'

## 安卓版说明（v2）

这是 MarkText 阅读器的安卓版：底部导航切换阅读、目录、搜索、最近、设置；
点目录条目跳转标题；搜索支持区分大小写/全词/正则与查找替换；
设置里可换与桌面相同的全部主题、字号、行高、打字机/专注模式、中英界面，
可新建/编辑源码（格式按钮、撤销重做）、保存与另存为、
导出 HTML/Markdown/纯文本、系统打印为 PDF。公式由 KaTeX 真排版、
Mermaid 图表真渲染（资源与桌面 Web 层同版本，离线打包）。
解析与渲染由 Rust 内核 reader-core 完成，和桌面版同一套代码。

- [x] 打开 .md 文件（系统选择器，零权限）
- [x] 从其他应用分享/打开 Markdown
- [x] 目录抽屉、全文搜索替换、最近文件、主题字号行高
- [x] 源码编辑、保存/另存为、导出与打印 PDF
EOF
  } > assets/demo.md

  echo "== 写 SYNC-INFO（内核指纹，进 APK 可查）"
  {
    echo "marktext-reader android sync info"
    echo "jni-api=2"
    grep -E '^version' "$DESK/crates/core/Cargo.toml" | head -1 | sed 's/^/core-/' | tr -d ' "'
    core_fingerprint
    (cd assets && sha256sum katex.min.js mermaid.min.js demo.md)
  } > assets/SYNC-INFO.txt
  cat assets/SYNC-INFO.txt
}

check_parity() {
  echo "== JNI/Java 接口一致性"
  local java_methods rust_methods
  java_methods=$(grep -oE 'native String [a-zA-Z]+' src/com/marktext/reader/NativeCore.java \
                 | awk '{print $3}' | sort)
  rust_methods=$(grep -oE 'Java_com_marktext_reader_NativeCore_[a-zA-Z]+' \
                 "$DESK/crates/android-jni/src/lib.rs" | sed 's/.*NativeCore_//' | sort -u)
  echo "Java native: $(echo $java_methods)"
  echo "Rust JNI   : $(echo $rust_methods)"
  if [ "$java_methods" != "$rust_methods" ]; then
    echo "ERROR: JNI/Java 接口不一致，先对齐再构建" >&2
    diff <(echo "$java_methods") <(echo "$rust_methods") || true
    exit 1
  fi
  echo "接口一致 ✅（$(echo "$java_methods" | wc -l) 个）"
  echo "== 静默 catch 检查"
  "$ENV/tools/check_silent_catch.sh" src
  echo "== 内核指纹（本次将编入的 core 版本）"
  core_fingerprint
}

sync_assets
check_parity
[ "$MODE" = assets ] && { echo "ASSETS SYNC OK"; exit 0; }
[ "$MODE" = check ] && { echo "CHECK OK（未构建）"; exit 0; }

if [ "${SKIP_TEST:-0}" != 1 ]; then
  echo "== host 侧 JNI 单测（cargo test -p reader-android-jni）"
  (cd "$DESK" && PATH="$HOME/.cargo/bin:$PATH" cargo test -p reader-android-jni 2>&1 | tail -15)
fi

echo "== 构建 APK"
./build.sh

echo "== 验证 APK"
"$ENV/tools/verify_apk.sh" marktext-reader.apk

mkdir -p "$(dirname "$OUT_APK")" "$ENV/releases"
cp -f marktext-reader.apk "$OUT_APK"
(cd "$(dirname "$OUT_APK")" && sha256sum "$(basename "$OUT_APK")" > "$(basename "$OUT_APK").sha256")
cp -f marktext-reader.apk "$ENV/releases/MarkText阅读器-v2.apk"
cp -f "$OUT_APK.sha256" "$ENV/releases/MarkText阅读器-v2.apk.sha256" 2>/dev/null || true
echo "SYNC+BUILD OK: $OUT_APK"
ls -lh "$OUT_APK"; cat "$OUT_APK.sha256"
