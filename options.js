// Encoder options for a panel's Advanced section, read from the codec module
// itself (nc-web `options.rs`), so the page never keeps its own copy of the
// engine's parameter registry: what each codec supports, its parameters
// (name, range, default, description) and the check of free-form overrides.
// The module loads on the page only once an Advanced section is first opened.
import { MODULE_URL, compiledModule } from './wasm.js';
import { DEFAULT_PRESET, streamExtension } from './codecs.js';
import { clipStartKeys } from './view-settings.js';
import { RGBA_COLOUR } from './colour.js';

let loading = null;

/**
 * The codec module's option queries, once it has loaded (later calls resolve at once):
 * - `codecOptions(codec)`: `{ filmGrain, blockQp, temporalLayers, secondReference, oneFrameDelay, ... }`;
 * - `parameterRegistry(codec)`: `[{ name, default, min, max, doc }]`, defaults being the codec's;
 * - `checkParameters(codec, text)`: the bad lines of `name=value` text, `[{ line, message }]`.
 * They are synchronous, so a codec change can re-check the settings before the restart reads them.
 */
export function loadOptions() {
  loading ??= import(MODULE_URL).then(async module => {
    await module.default({ module_or_path: await compiledModule() });
    const registries = new Map();
    return {
      codecOptions: codec => JSON.parse(module.codec_options(codec)),
      parameterRegistry: codec => {
        if (!registries.has(codec)) registries.set(codec, JSON.parse(module.parameter_registry(codec)));
        return registries.get(codec);
      },
      checkParameters: (codec, text) => JSON.parse(module.check_parameters(codec, text)),
    };
  }).catch(error => {
    // Not kept: the next Advanced section opened tries again.
    loading = null;
    throw error;
  });
  return loading;
}

// What the curated toggles stand for, as parameter settings.
// Persistence AQ: the probed setting of docs/handoff/block-aq.md (persist 2 + still 3).
export const PERSISTENCE_AQ = ['persist.strength=2'];
export const SECOND_REFERENCE = ['refs.second=1'];
/** One frame of delay: every picture may leave one frame after its own (nc-encoder `delay.rs`). */
const DELAY_FRAMES = 'structure.delay_frames';
export const ONE_FRAME_DELAY = [`${DELAY_FRAMES}=1`];
/** Whether an encoder with these override lines has a frame of delay (the last line that says so wins). */
export function delaysOutput(overrides = '') {
  const last = settingLines(overrides ?? '').map(line => line.split('=')).findLast(([name]) => name === DELAY_FRAMES);
  return Boolean(last) && +last[1] >= 0.5;
}
/** The layer choice that keeps the preset's own temporal structure (possibly adaptive layers). */
export const PRESET_LAYERS = 'preset';
/**
 * The layer count a temporal-layer choice asks the encoder for (`BrowserEncoder`'s
 * `temporal_layers`, the CLI's --temporal-layers N: exactly N layers on every frame, 1 flat),
 * or null for the preset's own structure.
 */
export const layerRequest = choice => (choice === PRESET_LAYERS ? null : +choice);

/** The CLI's `--preset` for a ladder preset, or null for Medium (the CLI's default). */
export function cliPreset(preset) {
  return preset === DEFAULT_PRESET ? null : preset;
}

/** The CLI's `--scalability` mode for a spatial layer count (L2T1, L3T1), or null for one layer. */
export function cliScalability(spatialLayers, temporalLayers = 1) {
  return spatialLayers > 1 ? `L${spatialLayers}T${temporalLayers}` : null;
}

/** The settings lines of an override text: comments and blank lines dropped. */
export function settingLines(text) {
  return text.split('\n').map(line => line.split('#')[0].trim()).filter(Boolean)
    .map(line => line.split('=').map(part => part.trim()).join('='));
}

/**
 * The CLI's colour signalling for the colour of the coded samples (colour.js names, as
 * nc-web `SourceFrame` reports them): the matrix the browser encoder signals (nc-web
 * `signalled_colour`), and `--range full` for full range. AV2's subset has no colour syntax.
 */
export function cliColour(codec, colour) {
  if (!colour || codec === 'av2') return [];
  const [family, range] = colour.split('-');
  return [`--colour ${family}`, ...(range === 'full' ? ['--range full'] : [])];
}

/**
 * The `nanocodec encode` command with the settings of `config` (as Panel.config returns it)
 * for `frames` frames of samples of `colour` (default RGBA_COLOUR, the scene's): codec, size,
 * rate, key interval, quantizer seed, preset, spatial layers, overrides, film grain, the
 * still-camera noise handling, psychovisual RD, keys requested "On clip start" and the colour the browser
 * encoder signals, so the command codes the page's stream byte for byte.
 */
export function cliCommand(config, frames, colour = RGBA_COLOUR) {
  const args = ['nanocodec encode', `--codec ${config.codec}`, '--input source.yuv',
    `--width ${config.width}`, `--height ${config.height}`, `--fps ${config.fps}`, `--frames ${frames}`,
    `--intra-period ${config.keyInterval}`, `--qp ${config.qp}`];
  if (config.rateMode === 'cbr') args.push(`--bitrate ${config.targetKbps}`, `--peak-bitrate ${config.peakKbps}`, `--buffer-ms ${config.bufferMs}`);
  const preset = cliPreset(config.preset), layers = config.layerRequest ?? null;
  const scalability = cliScalability(config.spatialLayers, layers ?? 1);
  if (preset) args.push(`--preset ${preset}`);
  if (scalability) args.push(`--scalability ${scalability}`);
  else if (layers) args.push(`--temporal-layers ${layers}`);
  for (const setting of settingLines(config.overrides)) args.push(`--param ${setting}`);
  if (config.filmGrain) args.push('--film-grain');
  if (config.stillCamera) args.push('--still-camera');
  if (config.psyRd) args.push(`--psy-rd ${config.psyRd}`);
  args.push(...cliColour(config.codec, colour));
  // Keys "On clip start" on a loop of whole frames are the periodic ones; otherwise requested at each loop.
  if (config.keyAtClipStart && config.loopTicks) {
    for (const frame of clipStartKeys(config.loopTicks, config.step, config.fps, frames).requested) args.push(`--keyframe ${frame}`);
  }
  args.push(`--output stream.${streamExtension(config.codec)}`);
  return args.join(' ');
}
