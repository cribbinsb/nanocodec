// One view's picture shown inside the other view's viewport, for comparing the two
// in one place: the A/B flip (hold or tap 1 / 2: both viewports show one version)
// and the wipe layout (B over A right of a draggable divider). app.js drives both.
//
// The mirror is a canvas over the host view's own, the same size as the host's
// canvas and given the same CSS zoom transform (view-zoom.js), into which the
// source view's canvas is copied each animation frame (drawImage of a WebGL canvas
// works because it keeps its drawing buffer, renderer.js). Views of the same
// picture size line up pixel for pixel; a smaller one is scaled to the host's size.
// The wipe clips the mirror's wrapper, not the canvas, so the divider stays put
// on screen at any zoom. Pointer input goes through to the host viewport (zoom and
// pan work as usual), except on the divider's handle.

export class PictureMirror {
  /** `host`: the panel (panel.js) whose viewport shows the other's picture. */
  constructor(host) {
    this.host = host; this.source = null; this.frame = 0; this.split = 0.5;
    this.wrapper = document.createElement('div'); this.wrapper.className = 'mirror'; this.wrapper.hidden = true;
    this.canvas = document.createElement('canvas'); this.canvas.className = 'mirror-canvas';
    this.label = document.createElement('span'); this.label.className = 'mirror-label';
    this.wrapper.append(this.canvas, this.label);
    this.divider = document.createElement('div'); this.divider.className = 'wipe-divider'; this.divider.hidden = true;
    this.divider.setAttribute('role', 'slider'); this.divider.tabIndex = 0;
    this.divider.setAttribute('aria-label', 'Wipe position: A to the left, B to the right');
    this.listenDivider();
  }
  /**
   * Show `source`'s picture (a panel) over the host's: the whole picture, or with
   * `wipe` only right of the divider. `label`: what the mirror says it shows.
   */
  show(source, { wipe = false, label = '' } = {}) {
    if (!this.wrapper.isConnected) this.host.viewport.append(this.wrapper, this.divider);
    this.source = source; this.wipe = wipe;
    this.wrapper.hidden = false; this.divider.hidden = !wipe;
    this.label.textContent = label;
    this.wrapper.classList.toggle('wiping', wipe);
    this.placeSplit();
    if (!this.frame) this.frame = requestAnimationFrame(() => this.draw());
  }
  hide() {
    this.source = null; this.wrapper.hidden = true; this.divider.hidden = true;
    cancelAnimationFrame(this.frame); this.frame = 0;
  }
  get shown() { return this.source !== null; }
  /** Copy the source's picture at the host canvas's size and zoom; again next frame while shown. */
  draw() {
    this.frame = 0;
    if (!this.source) return;
    const host = this.host.canvas, from = this.source.canvas;
    if (this.canvas.width !== host.width || this.canvas.height !== host.height) { this.canvas.width = host.width; this.canvas.height = host.height; }
    for (const property of ['transform', 'transformOrigin', 'imageRendering']) this.canvas.style[property] = host.style[property];
    const context = this.canvas.getContext('2d');
    context.imageSmoothingEnabled = from.width !== host.width || from.height !== host.height;
    if (from.width && from.height) context.drawImage(from, 0, 0, host.width, host.height);
    this.frame = requestAnimationFrame(() => this.draw());
  }
  /** Clip the mirror to the right of the divider (the wipe), in viewport pixels. */
  placeSplit() {
    const percent = `${(this.split * 100).toFixed(2)}%`;
    this.wrapper.style.clipPath = this.wipe ? `inset(0 0 0 ${percent})` : '';
    this.divider.style.left = percent;
    this.divider.setAttribute('aria-valuenow', String(Math.round(this.split * 100)));
  }
  /** Drag the divider (or move it with the arrow keys when it has focus). */
  listenDivider() {
    const at = event => {
      const box = this.host.viewport.getBoundingClientRect();
      this.split = Math.min(1, Math.max(0, (event.clientX - box.left) / box.width));
      this.placeSplit();
    };
    this.divider.addEventListener('pointerdown', event => {
      event.stopPropagation();
      this.divider.setPointerCapture(event.pointerId);
      at(event);
    });
    this.divider.addEventListener('pointermove', event => { if (this.divider.hasPointerCapture(event.pointerId)) at(event); });
    this.divider.addEventListener('dblclick', event => event.stopPropagation());
    this.divider.addEventListener('keydown', event => {
      const step = { ArrowLeft: -WIPE_KEY_STEP, ArrowRight: WIPE_KEY_STEP }[event.key];
      if (!step) return;
      event.preventDefault(); event.stopPropagation();
      this.split = Math.min(1, Math.max(0, this.split + step));
      this.placeSplit();
    });
  }
}

/** An arrow key moves the focused wipe divider by this fraction of the picture. */
const WIPE_KEY_STEP = 0.05;
