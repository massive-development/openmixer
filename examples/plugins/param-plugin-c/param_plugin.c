/*
 * Example OpenMixer C-ABI version 2 plugin, a stage (`example.c-params`) with prepare and three
 * parameters. Built from `crates/om-plugins/include/openmixer_plugin.h` and the C standard library
 * alone.
 *
 * - `gain` (0..2, default 1) multiplies the audio.
 * - `tone` (0..1, default 0): at 0.5 or more the input is replaced by a 1 kHz sine at the rate
 *   given to prepare (default 48 kHz before the first prepare).
 * - `fault` (0..1, default 0): at 0.5 or more process reports OPENMIXER_STATUS_FAULT so the host
 *   stops calling that instance and passes its audio through.
 *
 * process and param_set do not allocate, lock or do I/O. create is the only call that allocates.
 */
#include "openmixer_plugin.h"

#include <math.h>
#include <stdlib.h>
#include <string.h>

#define INFO_TEXT                                                               \
  "{\"id\":\"org.openmixer.example.c-params\",\"name\":\"Example C-ABI C "     \
  "Params\",\"version\":\"1.0\",\"stage_id\":\"example.c-params\",\"kind\":\"fx\"}"

#define PARAM_COUNT 3u

static const char *const PARAM_INFO[PARAM_COUNT] = {
    "{\"id\":\"gain\",\"name\":\"Gain\",\"min\":0.0,\"max\":2.0,\"default\":1.0}",
    "{\"id\":\"tone\",\"name\":\"Tone\",\"min\":0.0,\"max\":1.0,\"default\":0.0}",
    "{\"id\":\"fault\",\"name\":\"Fault\",\"min\":0.0,\"max\":1.0,\"default\":0.0}",
};

typedef struct PluginState {
  double gain;
  double tone;
  double fault;
  double sample_rate;
  size_t max_block;
  int prepared;
  uint64_t sample_index;
} PluginState;

/* Copies text and a NUL into the host buffer, or clears it when it does not fit. */
static void write_text(const char *text, char *buf, size_t len) {
  size_t needed;

  if (buf == NULL || len == 0) {
    return;
  }
  needed = strlen(text);
  if (needed >= len) {
    buf[0] = '\0';
    return;
  }
  memcpy(buf, text, needed);
  buf[needed] = '\0';
}

static PluginState *state_of(void *instance) {
  return (PluginState *)instance;
}

static void plugin_info(char *buf, size_t len) {
  write_text(INFO_TEXT, buf, len);
}

static void *plugin_create(void) {
  PluginState *state = (PluginState *)calloc(1, sizeof(*state));
  if (state == NULL) {
    return NULL;
  }
  state->gain = 1.0;
  state->sample_rate = 48000.0;
  return state;
}

static void plugin_destroy(void *instance) {
  free(instance);
}

static int32_t plugin_process(void *instance, float *samples, size_t frames) {
  PluginState *state = state_of(instance);
  double step;
  float gain;
  int tone_on;

  if (state == NULL || (samples == NULL && frames != 0)) {
    return OPENMIXER_STATUS_REJECTED;
  }
  if (state->fault >= 0.5) {
    return OPENMIXER_STATUS_FAULT;
  }
  if (state->prepared && frames > state->max_block) {
    return OPENMIXER_STATUS_FAULT;
  }
  if (frames == 0) {
    return OPENMIXER_STATUS_OK;
  }
  gain = (float)state->gain;
  tone_on = state->tone >= 0.5;
  step = 6.28318530717958647692 * 1000.0 / state->sample_rate;
  for (size_t i = 0; i < frames; i++) {
    if (tone_on) {
      samples[i] = (float)sin(step * (double)state->sample_index);
      state->sample_index++;
    }
    samples[i] *= gain;
  }
  return OPENMIXER_STATUS_OK;
}

static int32_t plugin_prepare(void *instance, double sample_rate,
                              size_t max_block) {
  PluginState *state = state_of(instance);

  if (state == NULL || !isfinite(sample_rate) || !(sample_rate > 0.0) ||
      max_block == 0) {
    return OPENMIXER_STATUS_REJECTED;
  }
  state->sample_rate = sample_rate;
  state->max_block = max_block;
  state->prepared = 1;
  state->sample_index = 0;
  return OPENMIXER_STATUS_OK;
}

static uint32_t plugin_param_count(void) { return PARAM_COUNT; }

static void plugin_param_info(uint32_t index, char *buf, size_t len) {
  if (index < PARAM_COUNT) {
    write_text(PARAM_INFO[index], buf, len);
  }
}

static double plugin_param_get(void *instance, uint32_t index) {
  PluginState *state = state_of(instance);

  if (state == NULL) {
    return NAN;
  }
  switch (index) {
  case 0:
    return state->gain;
  case 1:
    return state->tone;
  case 2:
    return state->fault;
  default:
    return NAN;
  }
}

static int32_t plugin_param_set(void *instance, uint32_t index, double value) {
  PluginState *state = state_of(instance);

  if (state == NULL || !isfinite(value)) {
    return OPENMIXER_STATUS_REJECTED;
  }
  switch (index) {
  case 0:
    state->gain = value;
    return OPENMIXER_STATUS_OK;
  case 1:
    state->tone = value;
    return OPENMIXER_STATUS_OK;
  case 2:
    state->fault = value;
    return OPENMIXER_STATUS_OK;
  default:
    return OPENMIXER_STATUS_REJECTED;
  }
}

static const OpenMixerPluginVTable VTABLE = {
    .abi_version = OPENMIXER_ABI_VERSION,
    .info = plugin_info,
    .create = plugin_create,
    .destroy = plugin_destroy,
    .process = plugin_process,
    .prepare = plugin_prepare,
    .param_count = plugin_param_count,
    .param_info = plugin_param_info,
    .param_get = plugin_param_get,
    .param_set = plugin_param_set,
};

const OpenMixerPluginVTable *openmixer_plugin_entry(void) { return &VTABLE; }
