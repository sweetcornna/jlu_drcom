#!/usr/bin/env bash
# Build against the SDK's own musl, including targets without rustup binaries.
set -euo pipefail
cd "$(dirname "$0")"
arch="${1:?expected OpenWrt package architecture}"
cc="${2:?expected path to SDK gcc}"
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-nightly-2026-12-27}"
flags="-C link-self-contained=no -C target-feature=-crt-static -Zlocation-detail=none --cfg=libc_unstable_musl_v1_2"
case "$arch" in
  x86_64) target=x86_64-unknown-linux-musl ;;
  i386_pentium-mmx) target=i586-unknown-linux-musl ;;
  i386_*) target=i686-unknown-linux-musl ;;
  aarch64_*) target=aarch64-unknown-linux-musl ;;
  arm_arm1176*) target=arm-unknown-linux-musleabihf ;;
  arm_arm926*|arm_xscale) target=armv5te-unknown-linux-musleabi ;;
  arm_cortex-*_neon*|arm_cortex-*_vfp*) target=armv7-unknown-linux-musleabihf ;;
  arm_cortex-*) target=armv7-unknown-linux-musleabi ;;
  arm_fa526|armeb_xscale)
    # Use Rust's ARMv5 musl runtime with the SDK CPU/endian settings.
    mkdir -p target
    # The target name selects Rust's pre-v6 Linux atomic helpers. The LLVM
    # target below controls the actual ISA and byte order.
    target=target/armv5te-openwrt-linux-musleabi.json
    if [[ $arch == arm_fa526 ]]; then target=target/armv4t-openwrt-linux-musleabi.json; fi
    rustc -Z unstable-options --print target-spec-json --target armv5te-unknown-linux-musleabi |
      python3 -c '
import json, sys
spec = json.load(sys.stdin)
if sys.argv[1] == "armeb_xscale":
    spec["target-endian"] = "big"
    spec["data-layout"] = "E" + spec["data-layout"][1:]
    spec["llvm-target"] = "armebv5te-unknown-linux-musleabi"
else:
    spec["llvm-target"] = "armv4-unknown-linux-musleabi"
    spec["has-thumb-interworking"] = False
json.dump(spec, sys.stdout)' "$arch" > "$target"
    if [[ $arch == arm_fa526 ]]; then
      # The FA526 has no Thumb state. Adapt the ARM assembly returns in a
      # private build copy of compiler_builtins, leaving rust-src untouched.
      export RUSTC_WRAPPER="$PWD/target/armv4-rustc"
      cat > "$RUSTC_WRAPPER" <<'EOF'
#!/usr/bin/env bash
set -eu
args=("$@")
for i in "${!args[@]}"; do
    case "${args[i]}" in
        */compiler-builtins/compiler-builtins/src/lib.rs)
            dir=$(dirname "${args[i]}")
            tmp="$CARGO_TARGET_DIR/armv4-src"
            mkdir -p "$tmp/builtins"
            cp -R "$dir" "$tmp/builtins/"
            ln -sfn "$dir/../../libm" "$tmp/libm"
            sed -i 's/"bx lr"/"mov pc, lr"/g' "$tmp/builtins/src/arm.rs"
            args[i]="$tmp/builtins/src/lib.rs"
            break
            ;;
    esac
done
exec "${args[@]}"
EOF
      chmod +x "$RUSTC_WRAPPER"
    fi
    ;;
  mips_*|mipsel_*)
    target="${arch%%_*}-unknown-linux-musl"
    case "$arch" in
      *_mips32|*_4kec) flags+=" -C target-cpu=mips32 -C target-feature=-mips32r2" ;;
      *_24kf) flags+=" -C target-feature=-soft-float" ;;
    esac
    ;;
  mips64_*|mips64el_*)
    target="${arch%%_*}-unknown-linux-muslabi64"
    flags+=" -C link-arg=-mabi=64 -C target-feature=+soft-float"
    ;;
  powerpc64_*) target=powerpc64-unknown-linux-musl ;;
  powerpc_8548)
    # OpenWrt's e500 SDK uses the regular musl soft-float ABI, not muslspe.
    # Build std and the client alike without classic FPU or SPE instructions.
    target=powerpc-unknown-linux-musl
    flags+=" -C target-cpu=e500 -Zllvm-target-feature=+msync,-hard-float,-fpu,-spe"
    flags+=" -C link-arg=-mcpu=8548 -C link-arg=-msoft-float"
    ;;
  powerpc_*) target=powerpc-unknown-linux-musl ;;
  riscv64_*) target=riscv64gc-unknown-linux-musl ;;
  loongarch64_*) target=loongarch64-unknown-linux-musl ;;
  *) echo "No Rust target for $arch" >&2; exit 1 ;;
esac

name=$(basename "$target" .json)
suffix=${name//-/_}
export "CARGO_TARGET_${suffix^^}_LINKER=$cc" "CC_${suffix}=$cc"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
export RUSTFLAGS="$flags ${DRCOM_RUSTFLAGS:-}"
extra=()
if [[ $target == *.json ]]; then extra+=(-Zjson-target-spec); fi
# Keep the SDK build small without changing diagnostics during local development.
CARGO_PROFILE_RELEASE_OPT_LEVEL=z CARGO_PROFILE_RELEASE_PANIC=immediate-abort \
  cargo build --release --locked --target "$target" -Zpanic-immediate-abort \
    -Zbuild-std=std,panic_abort "${extra[@]}"
cp "$CARGO_TARGET_DIR/$name/release/drcom" ./drcom
