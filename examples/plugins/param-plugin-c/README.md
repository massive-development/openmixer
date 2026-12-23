# Example C-ABI v2 plugin in C

`param_plugin.c` is an original OpenMixer plugin written in C against
`crates/om-plugins/include/openmixer_plugin.h` alone. It exports
`openmixer_plugin_entry` with a version 2 table: `prepare`, three parameters (`gain`, `tone`,
`fault`) and status returns from `process`/`prepare`/`param_set`.

- `gain` (0..2, default 1) multiplies the audio.
- `tone` (0..1, default 0): at 0.5 or more, replace the input with a 1 kHz sine at the rate given
  to `prepare` (48 kHz until prepared). `prepare` resets the sine phase.
- `fault` (0..1, default 0): at 0.5 or more, `process` returns `OPENMIXER_STATUS_FAULT`; the host
  stops calling that instance and passes audio through.

`process` and `param_set` do not allocate, lock, block or do I/O. `create` allocates its state
with `calloc`; `destroy` frees it. Pointer and argument checks return `OPENMIXER_STATUS_REJECTED`,
and `prepare` rejects non-finite/non-positive sample rates and a zero block size. The host treats
any non-zero status from `process`/`prepare` as a fault and bypasses that instance; a
`param_set` rejection is not a fault.

Build it as a shared library (Linux):

```sh
cc -shared -fPIC -O2 -std=c11 -Wall -Wextra -Werror -Wpedantic \
  -I crates/om-plugins/include \
  examples/plugins/param-plugin-c/param_plugin.c -lm -o libparam_plugin_c.so
```

On macOS use `-dynamiclib` instead of `-shared`. Copy the resulting library into the OpenMixer
plugin folder. The C-plugin tests in `crates/om-plugins/tests/dynamic_load.rs` build it the same
way (using `CC` if set, otherwise `cc`) and exercise it through the host loader.
