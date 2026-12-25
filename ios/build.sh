#!/bin/sh
# Builds totems-core and its C interface for iPhone and the simulator, then
# makes the Xcode project. Needs full Xcode (not only the Command Line
# Tools) and XcodeGen (brew install xcodegen).
set -e
cd "$(dirname "$0")/.."
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
cargo build --release -p totems-ffi --target aarch64-apple-ios
cargo build --release -p totems-ffi --target aarch64-apple-ios-sim
cd ios
xcodegen generate
echo "Open ios/TotemsProof.xcodeproj, pick a simulator or your iPhone, and Run."
