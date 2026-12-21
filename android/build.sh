#!/bin/bash
# MarkText 阅读器安卓版 v2：Rust reader-core 编 arm64 .so + Java 壳，手工流水线（SOP）
# 构建前自动跑 sync.sh --assets-only（主题表/KaTeX/Mermaid/demo 与桌面同步，
# 桌面 core/gui 只读）。全量同步+验证+归档用 ./sync.sh。
set -euo pipefail
cd "$(dirname "$0")"
REPO=$(cd .. && pwd)
ENV=${ANDROID_ENV:-$HOME/workspace/android-env}
export JAVA_HOME=${JAVA_HOME:-$ENV/jdk17}
export PATH=$JAVA_HOME/bin:$HOME/.cargo/bin:$PATH
SDK=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$ENV/sdk}}
BT=$SDK/build-tools/34.0.0
AJAR=$SDK/platforms/android-34/android.jar
NDK=${ANDROID_NDK_HOME:-$SDK/ndk-26d}
LLVM=$NDK/toolchains/llvm/prebuilt/linux-x86_64/bin
API=26
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$LLVM/aarch64-linux-android$API-clang
export CC_aarch64_linux_android=$LLVM/aarch64-linux-android$API-clang
export AR_aarch64_linux_android=$LLVM/llvm-ar

./sync.sh --assets-only
if [ -x "$ENV/tools/check_silent_catch.sh" ]; then "$ENV/tools/check_silent_catch.sh" src; else grep -rn "catch.*{ *}" src && exit 1 || true; fi

echo "== Rust 内核 arm64 编译 (reader-android-jni, release)"
(cd "$REPO" && cargo build -p reader-android-jni \
  --target aarch64-linux-android --release 2>&1 | tail -3)
SO=$REPO/target/aarch64-linux-android/release/libreader_core_jni.so
file "$SO"

echo "== JNI 符号校验（.so 导出 vs NativeCore.java）"
for m in $(grep -oE 'native String [a-zA-Z]+' src/com/marktext/reader/NativeCore.java | awk '{print $3}'); do
  if $LLVM/llvm-nm -D "$SO" | grep -q "Java_com_marktext_reader_NativeCore_$m$"; then
    echo "  ✅ $m"
  else
    echo "  ❌ .so 缺 JNI 符号: $m" >&2; exit 1
  fi
done

rm -rf build && mkdir -p build/classes build/dex build/lib/arm64-v8a
cp "$SO" build/lib/arm64-v8a/
$LLVM/llvm-strip build/lib/arm64-v8a/libreader_core_jni.so

echo "== aapt2 / javac / d8"
$BT/aapt2 compile --dir res -o build/res.zip
$BT/aapt2 link -o build/app-unsigned.apk -I $AJAR --manifest AndroidManifest.xml \
  -A assets build/res.zip --min-sdk-version 26 --target-sdk-version 34
$JAVA_HOME/bin/javac -encoding UTF-8 -source 17 -target 17 -classpath $AJAR \
  -d build/classes $(find src -name '*.java')
$BT/d8 --lib $AJAR --output build/dex $(find build/classes -name '*.class')
cd build && zip -q app-unsigned.apk -j dex/classes.dex && zip -q -r app-unsigned.apk lib && cd ..

$BT/zipalign -f -p 4 build/app-unsigned.apk build/app-aligned.apk
if [ ! -f debug.keystore ]; then
  $JAVA_HOME/bin/keytool -genkeypair -keystore debug.keystore -storepass android \
    -keypass android -alias androiddebugkey -keyalg RSA -keysize 2048 -validity 10000 \
    -dname "CN=Android Debug,O=Android,C=US"
fi
$BT/apksigner sign --ks debug.keystore --ks-pass pass:android --key-pass pass:android \
  --out marktext-reader.apk build/app-aligned.apk
echo "BUILD OK: $(pwd)/marktext-reader.apk"
ls -lh marktext-reader.apk
