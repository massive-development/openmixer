# Example C-ABI v2 plugin in C

`param_plugin.c` is an original OpenMixer plugin written in C against
`crates/om-plugins/include/openmixer_plugin.h` alone. It exports
`openmixer_plugin_entry` with a version 2 table: `prepare`, three parameters (`gain`, `tone`,
`fault`) and status returns from `process`/`prepare`/`param_set`.

- `gain` (0..2, default 1) multiplies the audio.
- `tone` (0..1, default 0): at 0.5 or more, replace the input with a 1 kHz square wave at the rate
  given to `prepare` (48 kHz until prepared), generated from a bounded phase accumulator in
  `[0, 1)`. `prepare` resets the phase. No trig call runs per sample.
- `fault` (0..1, default 0): at 0.5 or more, `process` returns `OPENMIXER_STATUS_FAULT`; the host
  stops calling that instance and passes audio through.

`process` and `param_set` do not allocate, lock, block or do I/O. `create` allocates its state
with `calloc`; `destroy` frees it. `param_set` validates the index, finite value and declared range
and returns `OPENMIXER_STATUS_REJECTED` for invalid requests; the host also clamps values to
`[min, max]` before calling it. `prepare` rejects non-finite/non-positive sample rates and a zero
block size. `process` faults if `frames > max_block` after `prepare`. `info` and `param_info`
clear the buffer when it is too small. The host treats any non-zero status from
`process`/`prepare` as a fault and bypasses that instance; a `param_set` rejection is not a fault.

Build it as a shared library (Linux):

```sh
cc -shared -fPIC -O2 -std=c11 -Wall -Wextra -Werror -Wpedantic \
  -I crates/om-plugins/include \
  examples/plugins/param-plugin-c/param_plugin.c -lm -o libparam_plugin_c.so
```

On macOS use `-dynamiclib` instead of `-shared`. With MSVC:

```bat
cl /nologo /O2 /W4 /WX /std:c11 /LD /I crates\om-plugins\include ^
  examples\plugins\param-plugin-c\param_plugin.c /Fe:param_plugin_c.dll
```

The header's `OPENMIXER_PLUGIN_EXPORT` marks the entry point for export on Windows and applies
default visibility on GCC/Clang. Copy the resulting library into the OpenMixer plugin folder. The
C-plugin tests in `crates/om-plugins/tests/dynamic_load.rs` and `c_plugin_leak.rs` build it with a
compatible system compiler (using `CC` if set, otherwise a probe of `cc`/`clang`/`gcc`, or
`cl`/`clang-cl`/`clang`/`cc`/`gcc` on Windows) and exercise it through the host loader; the tests
skip cleanly when no compatible compiler is available.
