// A live panel's collapsed "Advanced" section: the panel's general encoder
// settings (rate control, peak rate, buffer, key interval, still-camera noise
// handling; panel.js owns them), then curated toggles for what the selected
// codec supports (film grain, persistence AQ, temporal layers, second reference; the frame
// delay, which the panel shows among its main settings)
// and a free-form `name=value` editor checked against the engine's parameter
// registry (options.js). Its settings apply over the panel's preset.
import { ONE_FRAME_DELAY, loadOptions, PERSISTENCE_AQ, PRESET_LAYERS, SECOND_REFERENCE, layerRequest, settingLines } from './options.js';
import { escapeHtml, inapplicable } from './html.js';

const TIPS = {
  filmGrain: 'Experimental AV1 film grain synthesis: the encoder measures the texture that coding smoothed away and signals grain parameters; the decoder re-synthesizes the grain on its output. The WASM decoder\'s grain synthesis is still slow scalar code (no SIMD yet), so decode time rises, roughly doubling on textured clips. PSNR is measured on the grained output and drops by construction. Clean content is gated off and gets no grain.',
  blockQp: 'Persistence AQ (persist.strength=2): finer block quantizers where past frames predict a block well, coarser where nothing does. Off by default: it lost on BD-rate overall. The reuse term (persist.reuse: still blocks refined to the quality their reuse warrants) is off too since 2026-12-11.',
  temporalLayers: 'Temporal layers (layers.count, fixed with layers.adaptive=0): a hierarchical-P structure whose upper layers a receiver may drop. Costs some compression; not with the second reference. "Preset\'s own" keeps the preset\'s structure, which may layer adaptively (H.264; AV1 and AV2 fast rungs).',
  secondReference: 'Second reference (refs.second=1): inter blocks may also predict from the last high-quality frame, at a second mode decision per block. Not with temporal layers.',
  oneFrameDelay: 'One frame of delay (structure.delay_frames=1): the encoder may wait for the next frame before it codes this one. That lets it use B frames, pictures predicted from the one after them as well as the ones before; it chooses by itself, from the recent pictures, when to use them. Usually fewer bits at the same quality, but some fast scenes get worse. Every view is shown one frame later (33 ms at 30 fps).',
  layersOneFrameDelay: 'With one frame of delay the encoder chooses the order of its pictures itself, so no layer count can be fixed: set Frame delay to None first',
};

export class Advanced {
  /** `changed()` restarts the panel's encoder with the new settings; `general`: the panel's own controls, shown first. */
  constructor(letter, codec, changed, general) {
    this.codec = codec; this.changed = changed;
    this.api = null; this.supported = null; this.registry = []; this.applied = '';
    this.element = document.createElement('details'); this.element.className = 'advanced';
    this.element.innerHTML = `<summary>Advanced</summary>
      <p class="advanced-loading">Loading the codec's options…</p>
      <div class="advanced-toggles" hidden>
        <label class="toggle" data-option="filmGrain" title="${escapeHtml(TIPS.filmGrain)}"><input class="film-grain" type="checkbox">Film grain · slow decode</label>
        <label class="toggle" data-option="blockQp" title="${escapeHtml(TIPS.blockQp)}"><input class="persist-aq" type="checkbox">Persistence AQ</label>
        <label class="compact-control" data-option="temporalLayers" title="${escapeHtml(TIPS.temporalLayers)}">Temporal layers<select class="layers"><option value="preset" selected>Preset's own</option><option value="1">1 · flat</option><option value="2">2 · L1T2</option><option value="3">3 · L1T3</option></select></label>
        <label class="toggle" data-option="secondReference" title="${escapeHtml(TIPS.secondReference)}"><input class="second-ref" type="checkbox">Second reference</label>
        <label class="compact-control live-only" data-option="oneFrameDelay" title="${escapeHtml(TIPS.oneFrameDelay)}">Frame delay<select class="one-frame-delay"><option value="0" selected>None</option><option value="1">1 frame · B frames</option></select></label>
      </div>
      <label class="param-label" for="params-${letter}">Parameter overrides <small>name=value per line, over the preset</small></label>
      <div class="param-find"><input class="param-search" list="param-names-${letter}" placeholder="Find a parameter…" aria-label="Find a parameter"><button type="button" class="param-add" disabled>Add</button></div>
      <datalist id="param-names-${letter}"></datalist>
      <p class="param-doc"></p>
      <textarea id="params-${letter}" class="param-text" rows="3" spellcheck="false" placeholder="e.g. rate.aq_strength=1"></textarea>
      <ul class="param-errors" aria-live="polite"></ul>`;
    this.element.querySelector('summary').after(general);
    const $ = selector => this.element.querySelector(selector);
    this.filmGrain = $('.film-grain'); this.persist = $('.persist-aq'); this.layers = $('.layers'); this.secondRef = $('.second-ref'); this.frameDelay = $('.one-frame-delay');
    this.search = $('.param-search'); this.addButton = $('.param-add'); this.names = $('datalist'); this.doc = $('.param-doc');
    this.text = $('.param-text'); this.errors = $('.param-errors');
    this.element.addEventListener('toggle', () => { if (this.element.open) this.load(); });
    this.syncToggles();
    for (const control of [this.filmGrain, this.persist, this.layers, this.secondRef, this.frameDelay]) control.addEventListener('change', () => { this.syncToggles(); changed(); });
    this.search.addEventListener('input', () => this.describe());
    this.addButton.addEventListener('click', () => this.addSearched());
    this.text.addEventListener('change', () => { if (this.check()) changed(); });
  }
  async load() {
    try { this.api = await loadOptions(); this.setCodec(this.codec); } catch (error) {
      this.element.querySelector('.advanced-loading').textContent = `Could not load the codec's options: ${error.message}`;
    }
  }
  /** Show what `codec` supports and re-check the overrides for it (synchronous once loaded). */
  setCodec(codec) {
    this.codec = codec;
    if (!this.api) return;
    this.supported = this.api.codecOptions(codec);
    this.registry = this.api.parameterRegistry(codec);
    for (const label of this.element.querySelectorAll('[data-option]')) {
      const offered = this.supported[label.dataset.option];
      label.hidden = !offered;
      if (!offered) { for (const input of label.querySelectorAll('input')) input.checked = false; for (const select of label.querySelectorAll('select')) select.value = PRESET_LAYERS; }
    }
    this.syncToggles();
    this.names.innerHTML = this.registry.map(p => `<option value="${p.name}"></option>`).join('');
    this.element.querySelector('.advanced-loading').hidden = true;
    this.element.querySelector('.advanced-toggles').hidden = false;
    this.describe();
    this.applied = '';
    this.check();
  }
  /** The temporal-layer control (the panel shows it with the link's resilience options, link-panel.js). */
  get temporalLayersControl() { return this.element.querySelector('[data-option="temporalLayers"]'); }
  /** The frame-delay control (the panel shows it among its main settings). */
  get frameDelayControl() { return this.element.querySelector('[data-option="oneFrameDelay"]'); }
  /**
   * The temporal layer count the toggles fix (1 where the codec offers none or the preset's own
   * structure applies: the link treats that stream as one layer, as before 2026-12-05).
   */
  temporalLayerCount() { return this.offersLayers && this.layers.value !== PRESET_LAYERS ? +this.layers.value : 1; }
  /**
   * Whether the temporal-layer control applies: the codec offers layers, or its options are
   * not loaded yet (the control shows with the link's options before Advanced loads them,
   * and every codec takes them; setCodec resets it where one would not).
   */
  get offersLayers() { return this.supported === null || Boolean(this.supported.temporalLayers); }
  /** Whether the second reference is asked for. */
  get secondReference() { return Boolean(this.supported?.secondReference && this.secondRef.checked); }
  /** Whether a frame of delay is asked for (offered, as layers are, before the codec's options have loaded). */
  get oneFrameDelay() { return (this.supported === null || Boolean(this.supported.oneFrameDelay)) && this.frameDelay.value === '1'; }
  /** Turn the frame of delay on or off (a demo link). */
  useOneFrameDelay(on) {
    this.frameDelay.value = on ? '1' : '0';
    this.syncToggles();
  }
  /**
   * The engine refuses the second reference with temporal layers. A fixed temporal layer
   * count would have it code every picture in order, whatever the delay.
   */
  syncToggles() {
    if (this.oneFrameDelay) this.layers.value = PRESET_LAYERS;
    // The control may stand among the link's options (temporalLayersControl), with their tooltip.
    const layersBox = this.layers.closest('label');
    this.layersTip ??= layersBox.title;
    inapplicable(layersBox, [this.layers], this.oneFrameDelay, TIPS.layersOneFrameDelay, this.layersTip);
    const layered = +this.layers.value > 1;
    this.secondRef.disabled = layered;
    if (layered) this.secondRef.checked = false;
  }
  describe() {
    const spec = this.registry.find(p => p.name === this.search.value.trim());
    this.addButton.disabled = !spec;
    this.doc.textContent = spec ? `${spec.doc} · default ${spec.default}, range ${spec.min} to ${spec.max}` : '';
  }
  addSearched() {
    const spec = this.registry.find(p => p.name === this.search.value.trim());
    if (!spec) return;
    this.text.value = `${this.text.value.trimEnd()}${this.text.value.trim() ? '\n' : ''}${spec.name}=${spec.default}`;
    this.search.value = ''; this.describe();
    this.text.focus();
  }
  /** Check the editor's lines; only a valid text is applied. Returns whether it changed what applies. */
  check() {
    if (!this.api) return false;
    const errors = this.api.checkParameters(this.codec, this.text.value);
    this.errors.innerHTML = errors.map(e => `<li>Line ${e.line}: ${escapeHtml(e.message)}</li>`).join('');
    if (errors.length) this.errors.insertAdjacentHTML('beforeend', '<li class="not-applied">Not applied: fix these lines first.</li>');
    this.text.classList.toggle('invalid', errors.length > 0);
    if (errors.length || this.text.value === this.applied) return false;
    this.applied = this.text.value;
    return true;
  }
  /**
   * The encoder settings: `filmGrain`, `layerRequest` (the layer count asked for, null for the
   * preset's own structure; the editor's `layers.*` lines win over it), and `overrides` as
   * `name=value` lines, the toggles' settings first, then the editor's (so they win).
   */
  settings() {
    const offered = this.supported ?? {};
    const lines = [
      ...(offered.blockQp && this.persist.checked ? PERSISTENCE_AQ : []),
      ...(offered.secondReference && this.secondRef.checked ? SECOND_REFERENCE : []),
      ...(this.oneFrameDelay ? ONE_FRAME_DELAY : []),
      ...settingLines(this.applied),
    ];
    return { filmGrain: !!offered.filmGrain && this.filmGrain.checked, overrides: lines.join('\n'),
      layerRequest: this.offersLayers ? layerRequest(this.layers.value) : null };
  }
}
