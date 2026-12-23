# mptp_im_demo 的 just 配方。
#
# 手动执行方法仍保留在 README.md；这些配方只是把常用步骤串起来。
set shell := ["bash", "-euo", "pipefail", "-c"]

repo := justfile_directory()

# 默认：运行测试、nsh check，并打包 Android APK。
default: package

# 运行 Rust workspace 测试（含真实 TCP + smux E2E）。
test:
    timeout 300 cargo test --manifest-path {{repo}}/Cargo.toml --workspace -- --test-threads=1

# 对 crates/client_app 运行 nsh check。
check:
    cd {{repo}}/crates/client_app && nsh check

# 一次过完成：workspace 测试 → nsh check → 打包 x86_64 Android APK。
package: test check
    cd {{repo}}/crates/client_app && nsh package --target android --abi x86_64 -o .nsh/out-x86_64

# 运行 Linux 桌面开发会话（与 Android 同时运行时使用不同端口）。
desktop:
    cd {{repo}}/crates/client_app && nsh run --target linux --port 8791

# 打包 Linux 桌面版。
package-linux: check
    cd {{repo}}/crates/client_app && nsh package --target linux -o .nsh/out-linux

# 一条命令启动 README 中的终端 A/B/C：模拟器窗口 + im_server + client_app。
start:
    bash {{repo}}/scripts/android_demo.sh

# start 的别名。
android: start

# 与 android 相同，但模拟器使用 -no-window。
android-headless:
    IM_ANDROID_HEADLESS=1 bash {{repo}}/scripts/android_demo.sh
