# Release Notes

## Unreleased

Update Hyperlight core to 0.19.0, WASM and its AOT compiler to 0.17.0, and JS to 0.6.1.

### Breaking API Change

Replace separate heap and stack settings with `scratch_size`
(`WithScratchSize` in .NET). Scratch is the shared memory budget for the
guest heap, stack, and runtime overhead. The default is 60 MiB on Linux/macOS
and 600 MiB on Windows.

Scratch size must be a multiple of the host page size: typically 4 KiB on
Linux/Windows and 16 KiB on Apple Silicon. Whole MiB values meet these requirements.
The SDK does not round up the size; Hyperlight validates alignment.

Rebuild native and managed .NET components together: the native options layout changed.
