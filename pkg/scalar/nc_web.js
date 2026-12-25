let wasm;

let cachedUint8ArrayMemory0 = null;

function getUint8ArrayMemory0() {
    if (cachedUint8ArrayMemory0 === null || cachedUint8ArrayMemory0.byteLength === 0) {
        cachedUint8ArrayMemory0 = new Uint8Array(wasm.memory.buffer);
    }
    return cachedUint8ArrayMemory0;
}

let cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true, fatal: true });

cachedTextDecoder.decode();

const MAX_SAFARI_DECODE_BYTES = 2146435072;
let numBytesDecoded = 0;
function decodeText(ptr, len) {
    numBytesDecoded += len;
    if (numBytesDecoded >= MAX_SAFARI_DECODE_BYTES) {
        cachedTextDecoder = new TextDecoder('utf-8', { ignoreBOM: true, fatal: true });
        cachedTextDecoder.decode();
        numBytesDecoded = len;
    }
    return cachedTextDecoder.decode(getUint8ArrayMemory0().subarray(ptr, ptr + len));
}

function getStringFromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return decodeText(ptr, len);
}

let heap = new Array(128).fill(undefined);

heap.push(undefined, null, true, false);

let heap_next = heap.length;

function addHeapObject(obj) {
    if (heap_next === heap.length) heap.push(heap.length + 1);
    const idx = heap_next;
    heap_next = heap[idx];

    heap[idx] = obj;
    return idx;
}

function getObject(idx) { return heap[idx]; }

function dropObject(idx) {
    if (idx < 132) return;
    heap[idx] = heap_next;
    heap_next = idx;
}

function takeObject(idx) {
    const ret = getObject(idx);
    dropObject(idx);
    return ret;
}

let WASM_VECTOR_LEN = 0;

function passArray8ToWasm0(arg, malloc) {
    const ptr = malloc(arg.length * 1, 1) >>> 0;
    getUint8ArrayMemory0().set(arg, ptr / 1);
    WASM_VECTOR_LEN = arg.length;
    return ptr;
}

let cachedDataViewMemory0 = null;

function getDataViewMemory0() {
    if (cachedDataViewMemory0 === null || cachedDataViewMemory0.buffer.detached === true || (cachedDataViewMemory0.buffer.detached === undefined && cachedDataViewMemory0.buffer !== wasm.memory.buffer)) {
        cachedDataViewMemory0 = new DataView(wasm.memory.buffer);
    }
    return cachedDataViewMemory0;
}
/**
 * MS-SSIM of two `width` x `height` luma planes (rows without padding), as
 * the evaluation scores it (`nc_dsp::ms_ssim`); `None` for a plane too
 * small for five scales. The demo's metrics worker calls it with a source
 * luma and `BrowserDecoder::scored_luma`. Only in the analysis build.
 * # Errors
 * Rejects planes whose length is not `width * height`.
 * @param {Uint8Array} reference
 * @param {Uint8Array} distorted
 * @param {number} width
 * @param {number} height
 * @returns {number | undefined}
 */
export function ms_ssim_luma(reference, distorted, width, height) {
    try {
        const retptr = wasm.__wbindgen_add_to_stack_pointer(-32);
        const ptr0 = passArray8ToWasm0(reference, wasm.__wbindgen_export);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passArray8ToWasm0(distorted, wasm.__wbindgen_export);
        const len1 = WASM_VECTOR_LEN;
        wasm.ms_ssim_luma(retptr, ptr0, len0, ptr1, len1, width, height);
        var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
        var r2 = getDataViewMemory0().getFloat64(retptr + 8 * 1, true);
        var r4 = getDataViewMemory0().getInt32(retptr + 4 * 4, true);
        var r5 = getDataViewMemory0().getInt32(retptr + 4 * 5, true);
        if (r5) {
            throw takeObject(r4);
        }
        return r0 === 0 ? undefined : r2;
    } finally {
        wasm.__wbindgen_add_to_stack_pointer(32);
    }
}

const cachedTextEncoder = new TextEncoder();

if (!('encodeInto' in cachedTextEncoder)) {
    cachedTextEncoder.encodeInto = function (arg, view) {
        const buf = cachedTextEncoder.encode(arg);
        view.set(buf);
        return {
            read: arg.length,
            written: buf.length
        };
    }
}

function passStringToWasm0(arg, malloc, realloc) {

    if (realloc === undefined) {
        const buf = cachedTextEncoder.encode(arg);
        const ptr = malloc(buf.length, 1) >>> 0;
        getUint8ArrayMemory0().subarray(ptr, ptr + buf.length).set(buf);
        WASM_VECTOR_LEN = buf.length;
        return ptr;
    }

    let len = arg.length;
    let ptr = malloc(len, 1) >>> 0;

    const mem = getUint8ArrayMemory0();

    let offset = 0;

    for (; offset < len; offset++) {
        const code = arg.charCodeAt(offset);
        if (code > 0x7F) break;
        mem[ptr + offset] = code;
    }

    if (offset !== len) {
        if (offset !== 0) {
            arg = arg.slice(offset);
        }
        ptr = realloc(ptr, len, len = offset + arg.length * 3, 1) >>> 0;
        const view = getUint8ArrayMemory0().subarray(ptr + offset, ptr + len);
        const ret = cachedTextEncoder.encodeInto(arg, view);

        offset += ret.written;
        ptr = realloc(ptr, len, offset, 1) >>> 0;
    }

    WASM_VECTOR_LEN = offset;
    return ptr;
}
/**
 * `codec`'s registered parameters, as a JSON array of `{name, default,
 * min, max, doc}` (defaults are the codec's own).
 * # Errors
 * Rejects unknown codec names.
 * @param {string} codec
 * @returns {string}
 */
export function parameter_registry(codec) {
    let deferred3_0;
    let deferred3_1;
    try {
        const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
        const ptr0 = passStringToWasm0(codec, wasm.__wbindgen_export, wasm.__wbindgen_export2);
        const len0 = WASM_VECTOR_LEN;
        wasm.parameter_registry(retptr, ptr0, len0);
        var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
        var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
        var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
        var r3 = getDataViewMemory0().getInt32(retptr + 4 * 3, true);
        var ptr2 = r0;
        var len2 = r1;
        if (r3) {
            ptr2 = 0; len2 = 0;
            throw takeObject(r2);
        }
        deferred3_0 = ptr2;
        deferred3_1 = len2;
        return getStringFromWasm0(ptr2, len2);
    } finally {
        wasm.__wbindgen_add_to_stack_pointer(16);
        wasm.__wbindgen_export3(deferred3_0, deferred3_1, 1);
    }
}

/**
 * What the page may offer for `codec`, as JSON `{filmGrain, blockQp,
 * temporalLayers, secondReference}`.
 * # Errors
 * Rejects unknown codec names.
 * @param {string} codec
 * @returns {string}
 */
export function codec_options(codec) {
    let deferred3_0;
    let deferred3_1;
    try {
        const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
        const ptr0 = passStringToWasm0(codec, wasm.__wbindgen_export, wasm.__wbindgen_export2);
        const len0 = WASM_VECTOR_LEN;
        wasm.codec_options(retptr, ptr0, len0);
        var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
        var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
        var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
        var r3 = getDataViewMemory0().getInt32(retptr + 4 * 3, true);
        var ptr2 = r0;
        var len2 = r1;
        if (r3) {
            ptr2 = 0; len2 = 0;
            throw takeObject(r2);
        }
        deferred3_0 = ptr2;
        deferred3_1 = len2;
        return getStringFromWasm0(ptr2, len2);
    } finally {
        wasm.__wbindgen_add_to_stack_pointer(16);
        wasm.__wbindgen_export3(deferred3_0, deferred3_1, 1);
    }
}

/**
 * The bad lines of a `name=value` override list for `codec`, as a JSON
 * array of `{line, message}` (empty when every line is valid).
 * # Errors
 * Rejects unknown codec names.
 * @param {string} codec
 * @param {string} text
 * @returns {string}
 */
export function check_parameters(codec, text) {
    let deferred4_0;
    let deferred4_1;
    try {
        const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
        const ptr0 = passStringToWasm0(codec, wasm.__wbindgen_export, wasm.__wbindgen_export2);
        const len0 = WASM_VECTOR_LEN;
        const ptr1 = passStringToWasm0(text, wasm.__wbindgen_export, wasm.__wbindgen_export2);
        const len1 = WASM_VECTOR_LEN;
        wasm.check_parameters(retptr, ptr0, len0, ptr1, len1);
        var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
        var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
        var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
        var r3 = getDataViewMemory0().getInt32(retptr + 4 * 3, true);
        var ptr3 = r0;
        var len3 = r1;
        if (r3) {
            ptr3 = 0; len3 = 0;
            throw takeObject(r2);
        }
        deferred4_0 = ptr3;
        deferred4_1 = len3;
        return getStringFromWasm0(ptr3, len3);
    } finally {
        wasm.__wbindgen_add_to_stack_pointer(16);
        wasm.__wbindgen_export3(deferred4_0, deferred4_1, 1);
    }
}

function getArrayU8FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getUint8ArrayMemory0().subarray(ptr / 1, ptr / 1 + len);
}

let cachedFloat64ArrayMemory0 = null;

function getFloat64ArrayMemory0() {
    if (cachedFloat64ArrayMemory0 === null || cachedFloat64ArrayMemory0.byteLength === 0) {
        cachedFloat64ArrayMemory0 = new Float64Array(wasm.memory.buffer);
    }
    return cachedFloat64ArrayMemory0;
}

function passArrayF64ToWasm0(arg, malloc) {
    const ptr = malloc(arg.length * 8, 8) >>> 0;
    getFloat64ArrayMemory0().set(arg, ptr / 8);
    WASM_VECTOR_LEN = arg.length;
    return ptr;
}

let cachedUint16ArrayMemory0 = null;

function getUint16ArrayMemory0() {
    if (cachedUint16ArrayMemory0 === null || cachedUint16ArrayMemory0.byteLength === 0) {
        cachedUint16ArrayMemory0 = new Uint16Array(wasm.memory.buffer);
    }
    return cachedUint16ArrayMemory0;
}

function getArrayU16FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getUint16ArrayMemory0().subarray(ptr / 2, ptr / 2 + len);
}

function _assertClass(instance, klass) {
    if (!(instance instanceof klass)) {
        throw new Error(`expected instance of ${klass.name}`);
    }
}

function isLikeNone(x) {
    return x === undefined || x === null;
}

let cachedUint32ArrayMemory0 = null;

function getUint32ArrayMemory0() {
    if (cachedUint32ArrayMemory0 === null || cachedUint32ArrayMemory0.byteLength === 0) {
        cachedUint32ArrayMemory0 = new Uint32Array(wasm.memory.buffer);
    }
    return cachedUint32ArrayMemory0;
}

function passArray32ToWasm0(arg, malloc) {
    const ptr = malloc(arg.length * 4, 4) >>> 0;
    getUint32ArrayMemory0().set(arg, ptr / 4);
    WASM_VECTOR_LEN = arg.length;
    return ptr;
}

function getArrayF64FromWasm0(ptr, len) {
    ptr = ptr >>> 0;
    return getFloat64ArrayMemory0().subarray(ptr / 8, ptr / 8 + len);
}

const BrowserDecoderFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_browserdecoder_free(ptr >>> 0, 1));
/**
 * An independent subset decoder; no encoder instance or reconstruction is needed.
 */
export class BrowserDecoder {

    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        BrowserDecoderFinalization.unregister(this);
        return ptr;
    }

    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_browserdecoder_free(ptr, 0);
    }
    /**
     * Pack the latest frame's visible samples as I420 (Y, then Cb, then Cr,
     * rows without padding: `packed_frame_len` bytes) into the reused display
     * buffer and return its byte offset in WASM memory, read as for
     * `rgba_frame`. A WebGL display uploads the three planes and converts
     * them in a shader, moving 1.5 instead of 4 bytes per pixel.
     * # Errors
     * Rejects calls made before a frame has been decoded.
     * @returns {number}
     */
    i420_frame() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserdecoder_i420_frame(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            return r0 >>> 0;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Show the next picture the decoder has output but not shown yet
     * (H.264, HEVC and VVC show in output order, so one packet of a
     * stream that reorders can output several pictures, and
     * [`Self::finish`] outputs the last ones, and an AV2 packet can show a
     * picture twice); `false` when there is none, as for AV1 and VP9, which
     * show one picture per packet.
     * # Errors
     * A deep picture without an even 4:2:0 window.
     * @returns {boolean}
     */
    next_frame() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserdecoder_next_frame(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            return r0 !== 0;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Convert the latest frame to RGBA (`width * height * 4` bytes) with
     * `colour` (the matrix and range of the samples, `SourceFrame` names)
     * in a buffer this decoder reuses, and return its byte offset in the
     * module's WASM memory. JS reads it through a view of `memory.buffer`,
     * which is valid until the next call into the module (memory may grow);
     * copying from it into a reused canvas buffer avoids a per-frame
     * allocation. This is the CPU display path; `i420_frame` feeds a GPU
     * conversion.
     * # Errors
     * Rejects unknown colours, and calls made before a frame has been
     * decoded.
     * @param {string} colour
     * @returns {number}
     */
    rgba_frame(colour) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passStringToWasm0(colour, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            const len0 = WASM_VECTOR_LEN;
            wasm.browserdecoder_rgba_frame(retptr, this.__wbg_ptr, ptr0, len0);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            return r0 >>> 0;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * The `spatial_id` (`0..=3`) of the latest shown AV1 or VP9 frame (`0` on
     * single-layer streams and other codecs).
     * @returns {number}
     */
    get spatial_id() {
        const ret = wasm.browserdecoder_spatial_id(this.__wbg_ptr);
        return ret;
    }
    /**
     * Whether the latest [`Self::decode`] or [`Self::decode_frame`] call
     * produced a new shown picture (`false` when the selected operating point
     * dropped all frames in the packet, retaining the previous shown picture).
     * @returns {boolean}
     */
    get frame_shown() {
        const ret = wasm.browserdecoder_frame_shown(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Copy the luma of the latest decoded frame at the size the last `psnr`
     * call compared (a smaller spatial layer upscaled, as there) into a
     * reused buffer and return its byte offset in WASM memory
     * (`error_map_width * error_map_height` bytes, read as for
     * `rgba_frame`): the distorted plane `ms_ssim_luma` scores in the
     * metrics worker. Only in the analysis build.
     * # Errors
     * Rejects calls made before `psnr` has scored a decoded frame.
     * @returns {number}
     */
    scored_luma() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserdecoder_scored_luma(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            return r0 >>> 0;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Decode coded frame `index` and report its outcome, never throwing
     * for stream problems. `references` is the transport's dependency
     * signal (the frames it predicts from; over RTP, the AV1 dependency
     * descriptor), which RTP receivers should pass; else empty: H.264 and
     * HEVC streams, and AV1 streams with frame ids (`av1.frame_ids`, or a
     * long-term reference), then reveal a missing reference themselves; VP9
     * and AV2 streams cannot (`docs/handoff/loss-resilience.md`).
     * # Errors
     * Rejects indices that are not non-negative integers.
     * @param {Uint8Array} packet
     * @param {number} index
     * @param {Float64Array} references
     * @returns {DecodeOutcome}
     */
    decode_frame(packet, index, references) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passArray8ToWasm0(packet, wasm.__wbindgen_export);
            const len0 = WASM_VECTOR_LEN;
            const ptr1 = passArrayF64ToWasm0(references, wasm.__wbindgen_export);
            const len1 = WASM_VECTOR_LEN;
            wasm.browserdecoder_decode_frame(retptr, this.__wbg_ptr, ptr0, len0, index, ptr1, len1);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            return DecodeOutcome.__wrap(r0);
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Latest display I420 samples. Deep pictures are truncated to eight bits;
     * [`Self::decoded_i420_u16`] preserves the native samples for conformance.
     * # Errors
     * Rejects calls made before a frame has been decoded.
     * @returns {Uint8Array}
     */
    decoded_i420() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserdecoder_decoded_i420(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            var r3 = getDataViewMemory0().getInt32(retptr + 4 * 3, true);
            if (r3) {
                throw takeObject(r2);
            }
            var v1 = getArrayU8FromWasm0(r0, r1).slice();
            wasm.__wbindgen_export3(r0, r1 * 1, 1);
            return v1;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Switch coding-tool analysis on (from the next decoded picture) or
     * off; returns whether this codec's decoder supports it (every
     * codec). Only in the analysis build of the module; every
     * picture's block records are then kept for `analysis_frame`.
     * @param {boolean} on
     * @returns {boolean}
     */
    set_analysis(on) {
        const ret = wasm.browserdecoder_set_analysis(this.__wbg_ptr, on);
        return ret !== 0;
    }
    /**
     * Maximum visible width of the stream (`max_frame_width` on AV1, or the
     * current frame width on other codecs).
     * @returns {number}
     */
    get stream_width() {
        const ret = wasm.browserdecoder_stream_width(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Maximum visible height of the stream (`max_frame_height` on AV1, or the
     * current frame height on other codecs).
     * @returns {number}
     */
    get stream_height() {
        const ret = wasm.browserdecoder_stream_height(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Pack the latest decoded picture's analysis records
     * (`nc_common::stream_stats::pack_records`: `analysis_halfwords` `i16`
     * values per record) into a reused buffer and return its byte offset
     * in WASM memory, read as for `rgba_frame`; `analysis_length` is the
     * number of `i16` values. Without analysis the buffer is empty.
     * @returns {number}
     */
    analysis_frame() {
        const ret = wasm.browserdecoder_analysis_frame(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * The number of `i16` values `analysis_frame` packed.
     * @returns {number}
     */
    get analysis_length() {
        const ret = wasm.browserdecoder_analysis_length(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Width of the picture `error_map` measured (the source's).
     * @returns {number}
     */
    get error_map_width() {
        const ret = wasm.browserdecoder_error_map_width(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Announce the stream's full size (the sender's configured picture
     * size), so a smaller layer decoded first is scored and shown against
     * it (`stream_width`, `psnr`) as it is once a full-size frame came.
     * @param {number} width
     * @param {number} height
     */
    set_stream_size(width, height) {
        wasm.browserdecoder_set_stream_size(this.__wbg_ptr, width, height);
    }
    /**
     * Native chroma sample depth, or zero before the first frame. HEVC may
     * signal a different chroma depth from [`Self::bit_depth`].
     * @returns {number}
     */
    get chroma_bit_depth() {
        const ret = wasm.browserdecoder_chroma_bit_depth(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Native I420 samples as u16 words, retaining every significant bit.
     * At eight bits, words contain the original 0..255 values. For deep
     * conformance checks use this method; display methods return eight bits.
     * # Errors
     * Rejects calls made before a picture has been decoded.
     * @returns {Uint16Array}
     */
    decoded_i420_u16() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserdecoder_decoded_i420_u16(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            var r3 = getDataViewMemory0().getInt32(retptr + 4 * 3, true);
            if (r3) {
                throw takeObject(r2);
            }
            var v1 = getArrayU16FromWasm0(r0, r1).slice();
            wasm.__wbindgen_export3(r0, r1 * 2, 2);
            return v1;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Height of the picture `error_map` measured (the source's).
     * @returns {number}
     */
    get error_map_height() {
        const ret = wasm.browserdecoder_error_map_height(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * The number of `u32` sums `error_map` wrote.
     * @returns {number}
     */
    get error_map_length() {
        const ret = wasm.browserdecoder_error_map_length(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * `i16` values per packed analysis record.
     * @returns {number}
     */
    get analysis_halfwords() {
        const ret = wasm.browserdecoder_analysis_halfwords(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Select the operating point (`0..=31` on AV1, `0..=2` on VP9; default `0`)
     * before or between packets.
     * # Errors
     * Rejects non-zero operating points on codecs other than AV1 and VP9, and
     * out-of-range operating points.
     * @param {number} op
     */
    set_operating_point(op) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserdecoder_set_operating_point(retptr, this.__wbg_ptr, op);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Create a decoder for per-frame Annex-B (H.264, HEVC, VVC), raw OBU
     * (AV1, AV2) or VP9 frame packets.
     * # Errors
     * Rejects codec names other than h264, hevc, av1, vp9, av2 and vvc.
     * @param {string} codec
     */
    constructor(codec) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passStringToWasm0(codec, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            const len0 = WASM_VECTOR_LEN;
            wasm.browserdecoder_new(retptr, ptr0, len0);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            this.__wbg_ptr = r0 >>> 0;
            BrowserDecoderFinalization.register(this, this.__wbg_ptr, this);
            return this;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * PSNR-YUV of the latest decoded frame against the source frame it was
     * coded from, packed I420 (`SourceFrame::packed`; 6:1:1 weighting).
     * When the decoded frame is a smaller spatial layer or
     * adaptive-resolution picture of the same stream, it is upscaled to the
     * stream dimensions (`nc_dsp::display`) before scoring.
     * # Errors
     * Rejects calls made before a frame has been decoded, and a source
     * whose byte count matches neither the decoded frame nor the stream.
     * @param {Uint8Array} i420
     * @returns {number}
     */
    psnr(i420) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passArray8ToWasm0(i420, wasm.__wbindgen_export);
            const len0 = WASM_VECTOR_LEN;
            wasm.browserdecoder_psnr(retptr, this.__wbg_ptr, ptr0, len0);
            var r0 = getDataViewMemory0().getFloat64(retptr + 8 * 0, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            var r3 = getDataViewMemory0().getInt32(retptr + 4 * 3, true);
            if (r3) {
                throw takeObject(r2);
            }
            return r0;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Visible width of the latest decoded frame, or zero before the first frame.
     * @returns {number}
     */
    get width() {
        const ret = wasm.browserdecoder_width(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Decode one packet; the picture becomes the latest decoded frame.
     * # Errors
     * Every packet that does not decode, with its freeze reason
     * (`missing-reference: ...`, `missing-key: ...`, `corrupt: ...`); a
     * player uses `decode_frame` instead.
     * @param {Uint8Array} packet
     */
    decode(packet) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passArray8ToWasm0(packet, wasm.__wbindgen_export);
            const len0 = WASM_VECTOR_LEN;
            wasm.browserdecoder_decode(retptr, this.__wbg_ptr, ptr0, len0);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * The end of the stream: pictures still held for output order are
     * output, for [`Self::next_frame`] to show.
     * # Errors
     * As [`Self::decode`] for the last picture.
     */
    finish() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserdecoder_finish(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Visible height of the latest decoded frame, or zero before the first frame.
     * @returns {number}
     */
    get height() {
        const ret = wasm.browserdecoder_height(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Bit depth of the native luma samples, or zero before the first frame.
     * @returns {number}
     */
    get bit_depth() {
        const ret = wasm.browserdecoder_bit_depth(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * The squared error of the latest decoded frame against the source frame
     * the last `psnr` call scored it against, per block of the PSNR map's
     * fixed grid (`error_map::block_sse`: luma blocks row by row, then Cb,
     * then Cr), at the size `psnr` compared (`error_map_width` x
     * `error_map_height`: a smaller spatial layer is upscaled to the stream
     * size, as there). Returns the byte offset of the `u32` sums in WASM
     * memory, read as for `rgba_frame`; `error_map_length` is their count.
     * Only in the analysis build of the module.
     * # Errors
     * Rejects calls made before `psnr` has scored a decoded frame.
     * @returns {number}
     */
    error_map() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserdecoder_error_map(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            return r0 >>> 0;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * The pictures up to label `due` are due: if the decoder still holds one, for
     * a picture before it that never came, it has waited long enough.
     * # Errors
     * As [`Self::finish`].
     * @param {number} due
     */
    release_due(due) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserdecoder_release_due(retptr, this.__wbg_ptr, due);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * The label of the picture [`Self::show_due`] put on display (-1 before any).
     * @returns {number}
     */
    get shown_label() {
        const ret = wasm.browserdecoder_shown_label(this.__wbg_ptr);
        return ret;
    }
    /**
     * Decode one packet of a stream with a frame of delay, which shows the
     * picture `label` names (its source tick: labels order the pictures).
     * [`Self::show_due`] puts it on display when its time comes.
     * # Errors
     * As [`Self::decode`].
     * @param {Uint8Array} packet
     * @param {number} label
     */
    decode_delayed(packet, label) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passArray8ToWasm0(packet, wasm.__wbindgen_export);
            const len0 = WASM_VECTOR_LEN;
            wasm.browserdecoder_decode_delayed(retptr, this.__wbg_ptr, ptr0, len0, label);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Put the newest decoded picture labelled `due` or earlier on display;
     * `false` when there is no new one: the display keeps its picture.
     * @param {number} due
     * @returns {boolean}
     */
    show_due(due) {
        const ret = wasm.browserdecoder_show_due(this.__wbg_ptr, due);
        return ret !== 0;
    }
}
if (Symbol.dispose) BrowserDecoder.prototype[Symbol.dispose] = BrowserDecoder.prototype.free;

const BrowserEncoderFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_browserencoder_free(ptr >>> 0, 1));
/**
 * One browser encoder. A separate decoder instance consumes only its packets.
 */
export class BrowserEncoder {

    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        BrowserEncoderFinalization.unregister(this);
        return ptr;
    }

    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_browserencoder_free(ptr, 0);
    }
    /**
     * Hand over the second source frame before encoding the first; both
     * are still encoded in order afterwards.
     * # Errors
     * Rejects a frame of another size or colour than the configuration's.
     * @param {SourceFrame} source
     */
    look_ahead(source) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            _assertClass(source, SourceFrame);
            wasm.browserencoder_look_ahead(retptr, this.__wbg_ptr, source.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * The bytes that code the current picture. With a frame of delay AV1 and
     * VP9 send a picture shown second in the packet of the one before it, so
     * this can differ from the packet's size; over a stream the two sums agree.
     * @returns {number}
     */
    get coded_bytes() {
        const ret = wasm.browserencoder_coded_bytes(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Which source frame the current picture shows: its place, from 0, among
     * all given.
     * @returns {number}
     */
    get input_index() {
        const ret = wasm.browserencoder_input_index(this.__wbg_ptr);
        return ret;
    }
    /**
     * The current picture's packet, handed over: empty when its input coded
     * nothing ([`BrowserEncoder::repeat`]).
     * @returns {Uint8Array}
     */
    take_packet() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserencoder_take_packet(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var v1 = getArrayU8FromWasm0(r0, r1).slice();
            wasm.__wbindgen_export3(r0, r1 * 1, 1);
            return v1;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Hand over the next source frame of any stream, captured at
     * `timestamp_us` if given (as [`BrowserEncoder::encode_at`]).
     * [`BrowserEncoder::next_picture`] then has what is to be sent: one
     * picture, or with a frame of delay none, one or two, each at most one
     * input after its own.
     * # Errors
     * Rejects a frame of another size or colour than the configuration's.
     * @param {SourceFrame} source
     * @param {number | null} [timestamp_us]
     */
    encode_input(source, timestamp_us) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            _assertClass(source, SourceFrame);
            wasm.browserencoder_encode_input(retptr, this.__wbg_ptr, source.__wbg_ptr, !isLikeNone(timestamp_us), isLikeNone(timestamp_us) ? 0 : timestamp_us);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Go on to the next picture to send, in the order a receiver takes them,
     * which [`BrowserEncoder::take_packet`], [`BrowserEncoder::input_index`],
     * [`BrowserEncoder::key`] and the other getters then describe; `false`
     * when there is none.
     * @returns {boolean}
     */
    next_picture() {
        const ret = wasm.browserencoder_next_picture(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Temporal layer (`0..=2`) of the last encoded packet (`0` on flat streams).
     * @returns {number}
     */
    get temporal_layer() {
        const ret = wasm.browserencoder_temporal_layer(this.__wbg_ptr);
        return ret;
    }
    /**
     * Fraction of the configured bitrate buffer currently occupied.
     * @returns {number}
     */
    get buffer_fullness() {
        const ret = wasm.browserencoder_buffer_fullness(this.__wbg_ptr);
        return ret;
    }
    /**
     * Number of frames that exceeded the modeled bitrate buffer capacity.
     * @returns {number}
     */
    get buffer_overflows() {
        const ret = wasm.browserencoder_buffer_overflows(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Request a keyframe on the next input, preserving rate-control history.
     */
    request_keyframe() {
        wasm.browserencoder_request_keyframe(this.__wbg_ptr);
    }
    /**
     * Enable or update realtime bitrate control without restarting references.
     * # Errors
     * Rejects invalid targets, peak rates or buffer durations.
     * @param {number} target_kbps
     * @param {number} peak_kbps
     * @param {number} buffer_ms
     */
    set_rate_control(target_kbps, peak_kbps, buffer_ms) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserencoder_set_rate_control(retptr, this.__wbg_ptr, target_kbps, peak_kbps, buffer_ms);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Whether the encoder wants the second frame before the first
     * (`look_ahead`): only before the first frame, under rate control, for
     * codecs whose rate model sizes the first key from start-up camera
     * motion. The caller then holds frame 0 back one frame.
     * @returns {boolean}
     */
    get wants_look_ahead() {
        const ret = wasm.browserencoder_wants_look_ahead(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Loss feedback: the receiver decoded layer picture `frame_number`,
     * which acknowledges a long-term reference marked on it
     * (`Encoder::acknowledge_layer`).
     * # Errors
     * Rejects numbers that are not non-negative integers.
     * @param {number} frame_number
     */
    acknowledge_frame(frame_number) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserencoder_acknowledge_frame(retptr, this.__wbg_ptr, frame_number);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Loss feedback: the receiver is missing layer picture `frame_number`
     * (the 16-bit number `RtpReceiver` reports, `RtpReceiver::lost_frames`,
     * matched against the encoder's recent frames). The
     * next frame repairs it from the acknowledged long-term reference, or
     * is a key frame (a lost enhancement layer: an enhancement repair);
     * a lost top-temporal-layer picture needs nothing
     * (`Encoder::report_loss`, `Encoder::report_layer_loss`).
     * # Errors
     * Rejects numbers that are not non-negative integers.
     * @param {number} frame_number
     */
    report_lost_frame(frame_number) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserencoder_report_lost_frame(retptr, this.__wbg_ptr, frame_number);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Return to the fixed quantizer supplied at construction.
     */
    disable_rate_control() {
        wasm.browserencoder_disable_rate_control(this.__wbg_ptr);
    }
    /**
     * Supply an explicit transport packet-loss rate hint (`0.0..=0.5`) for
     * loss-aware CBR (`rate.loss_aware=1`).
     * @param {number} loss_rate
     */
    set_packet_loss_rate(loss_rate) {
        wasm.browserencoder_set_packet_loss_rate(this.__wbg_ptr, loss_rate);
    }
    /**
     * Whether the last encoded packet is a key frame.
     * @returns {boolean}
     */
    get key() {
        const ret = wasm.browserencoder_key(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Create a fixed-quantizer encoder. Dimensions and buffering are bounded.
     * `preset_name` is a rung of the speed ladder: "medium" (the codec's
     * Default), "slow", "fast", "faster" (every codec), "slower" (every codec
     * but H.264), "veryslow" (HEVC, VVC, AV1 and AV2), "veryfast" (H.264, AV1, VP9 and AV2)
     * or "ultrafast" (AV1) ([`nc_encoder::speeds`]
     * lists a codec's rungs); `spatial_layers` (optional, default 1) picks the
     * rung's file for two or three spatial layers (AV1 and VP9, at "medium"
     * and "fast");
     * `overrides` (optional) holds `name=value` lines applied over the
     * preset ([`check_parameters`] reports bad ones); `film_grain` (AV1 only)
     * turns on film grain synthesis, which the decoder applies to its
     * output. `colour` (optional, [`SourceFrame`] names, default `bt601`)
     * is the matrix and range of the input, which the stream signals
     * (AV2, whose subset has no colour syntax, signals nothing).
     * `still_camera` (optional, default off) adds the still-camera noise
     * handling over the preset, under `overrides`: it lowers the bitrate on
     * still noisy scenes, is off in every preset, and on AV1 may run a long
     * still stream slightly over target (`still_camera.rs` in nc-encoder).
     * `psy_rd` (optional, default off) is the psychovisual RD strength
     * (`psy.rd_strength`, 0-8, over `overrides`; `psy_rd.rs` in
     * nc-encoder): mode decision keeps the source's texture energy, at a
     * cost in PSNR/VMAF/MS-SSIM.
     * `temporal_layers` (optional) asks for exactly that many temporal
     * layers on every frame (1 flat, 2 L1T2, 3 L1T3), as the CLI's
     * `--temporal-layers`; absent, the preset's own structure applies.
     * # Errors
     * Rejects invalid codecs, presets, overrides, configurations, film
     * grain outside AV1, unknown colours, a negative or non-finite `psy_rd`,
     * or dimensions outside 64x64 to 1920x1080.
     * @param {string} codec
     * @param {number} width
     * @param {number} height
     * @param {number} qp
     * @param {number} fps
     * @param {number} key_interval
     * @param {string} preset_name
     * @param {string | null | undefined} overrides
     * @param {boolean} film_grain
     * @param {string | null} [colour]
     * @param {boolean | null} [still_camera]
     * @param {number | null} [spatial_layers]
     * @param {number | null} [psy_rd]
     * @param {number | null} [temporal_layers]
     */
    constructor(codec, width, height, qp, fps, key_interval, preset_name, overrides, film_grain, colour, still_camera, spatial_layers, psy_rd, temporal_layers) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passStringToWasm0(codec, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            const len0 = WASM_VECTOR_LEN;
            const ptr1 = passStringToWasm0(preset_name, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            const len1 = WASM_VECTOR_LEN;
            var ptr2 = isLikeNone(overrides) ? 0 : passStringToWasm0(overrides, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            var len2 = WASM_VECTOR_LEN;
            var ptr3 = isLikeNone(colour) ? 0 : passStringToWasm0(colour, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            var len3 = WASM_VECTOR_LEN;
            wasm.browserencoder_new(retptr, ptr0, len0, width, height, qp, fps, key_interval, ptr1, len1, ptr2, len2, film_grain, ptr3, len3, isLikeNone(still_camera) ? 0xFFFFFF : still_camera ? 1 : 0, isLikeNone(spatial_layers) ? 0xFFFFFF : spatial_layers, isLikeNone(psy_rd) ? 0x100000001 : Math.fround(psy_rd), isLikeNone(temporal_layers) ? 0xFFFFFF : temporal_layers);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            this.__wbg_ptr = r0 >>> 0;
            BrowserEncoderFinalization.register(this, this.__wbg_ptr, this);
            return this;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * The colour (`SourceFrame` names) the encoder expects and signals.
     * @returns {string}
     */
    get colour() {
        let deferred1_0;
        let deferred1_1;
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.browserencoder_colour(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            deferred1_0 = r0;
            deferred1_1 = r1;
            return getStringFromWasm0(r0, r1);
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
            wasm.__wbindgen_export3(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Encode one source frame as an access unit / AV1 temporal unit:
     * empty when the input repeated the picture ([`BrowserEncoder::repeat`]).
     * # Errors
     * Rejects a frame of another size or colour than the configuration's, and
     * a stream with a frame of delay (`structure.delay_frames`), whose inputs
     * give no packet or two ([`BrowserEncoder::encode_input`]).
     * @param {SourceFrame} source
     * @returns {Uint8Array}
     */
    encode(source) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            _assertClass(source, SourceFrame);
            wasm.browserencoder_encode(retptr, this.__wbg_ptr, source.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            var r3 = getDataViewMemory0().getInt32(retptr + 4 * 3, true);
            if (r3) {
                throw takeObject(r2);
            }
            var v1 = getArrayU8FromWasm0(r0, r1).slice();
            wasm.__wbindgen_export3(r0, r1 * 1, 1);
            return v1;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * The end of the stream: with a frame of delay
     * [`BrowserEncoder::next_picture`] then has the last input's picture too.
     */
    finish() {
        wasm.browserencoder_finish(this.__wbg_ptr);
    }
    /**
     * Whether the last input coded nothing (its packet is empty): it
     * repeated the picture (frame hold) or rate control dropped it. Send
     * nothing; the decoder keeps showing its last frame, which is the
     * picture for this input.
     * @returns {boolean}
     */
    get repeat() {
        const ret = wasm.browserencoder_repeat(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Whether pictures leave one input after their own
     * (`structure.delay_frames`): [`BrowserEncoder::encode_input`].
     * @returns {boolean}
     */
    get delayed() {
        const ret = wasm.browserencoder_delayed(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * [`BrowserEncoder::encode`] for a frame captured at `timestamp_us`
     * (microseconds, any origin): a live source whose frames may be skipped.
     * Rate control budgets the frame for the time since the previous one, so
     * the bitrate holds in real time.
     * # Errors
     * As [`BrowserEncoder::encode`].
     * @param {SourceFrame} source
     * @param {number} timestamp_us
     * @returns {Uint8Array}
     */
    encode_at(source, timestamp_us) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            _assertClass(source, SourceFrame);
            wasm.browserencoder_encode_at(retptr, this.__wbg_ptr, source.__wbg_ptr, timestamp_us);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            var r3 = getDataViewMemory0().getInt32(retptr + 4 * 3, true);
            if (r3) {
                throw takeObject(r2);
            }
            var v1 = getArrayU8FromWasm0(r0, r1).slice();
            wasm.__wbindgen_export3(r0, r1 * 1, 1);
            return v1;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Quantizer reported for the latest frame, in the codec's native scale.
     * @returns {number}
     */
    get quantizer() {
        const ret = wasm.browserencoder_quantizer(this.__wbg_ptr);
        return ret >>> 0;
    }
}
if (Symbol.dispose) BrowserEncoder.prototype[Symbol.dispose] = BrowserEncoder.prototype.free;

const DecodeOutcomeFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_decodeoutcome_free(ptr >>> 0, 1));
/**
 * One packet's outcome (`nc_common::outcome::FrameOutcome`): decoded, or
 * frozen. On a frozen packet the page keeps showing the picture it shows
 * (the decoder may no longer hold it) and sends a loss report naming
 * `report_index`.
 */
export class DecodeOutcome {

    static __wrap(ptr) {
        ptr = ptr >>> 0;
        const obj = Object.create(DecodeOutcome.prototype);
        obj.__wbg_ptr = ptr;
        DecodeOutcomeFinalization.register(obj, obj.__wbg_ptr, obj);
        return obj;
    }

    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        DecodeOutcomeFinalization.unregister(this);
        return ptr;
    }

    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_decodeoutcome_free(ptr, 0);
    }
    /**
     * The coded-frame index to report lost (the missing reference when
     * the dependency list named it, else this frame), or -1 when decoded.
     * @returns {number}
     */
    get report_index() {
        const ret = wasm.decodeoutcome_report_index(this.__wbg_ptr);
        return ret;
    }
    /**
     * Why the picture froze: `missing-reference` (an earlier frame was
     * lost or refused), `missing-key` (no key frame yet) or `corrupt`
     * (malformed or truncated packet); empty when decoded.
     * @returns {string}
     */
    get reason() {
        let deferred1_0;
        let deferred1_1;
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.decodeoutcome_reason(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            deferred1_0 = r0;
            deferred1_1 = r1;
            return getStringFromWasm0(r0, r1);
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
            wasm.__wbindgen_export3(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Whether a new picture was decoded.
     * @returns {boolean}
     */
    get decoded() {
        const ret = wasm.decodeoutcome_decoded(this.__wbg_ptr);
        return ret !== 0;
    }
}
if (Symbol.dispose) DecodeOutcome.prototype[Symbol.dispose] = DecodeOutcome.prototype.free;

const RtpLayerFilterFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_rtplayerfilter_free(ptr >>> 0, 1));
/**
 * Forwards the packets of one decode target, as a selective forwarding
 * server does (by the Dependency Descriptor alone).
 */
export class RtpLayerFilter {

    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        RtpLayerFilterFinalization.unregister(this);
        return ptr;
    }

    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_rtplayerfilter_free(ptr, 0);
    }
    /**
     * Forward spatial layers up to `spatial` and temporal layers up to
     * `temporal`, reading the descriptor at `dependency_descriptor_id`.
     * @param {number} dependency_descriptor_id
     * @param {number} spatial
     * @param {number} temporal
     */
    constructor(dependency_descriptor_id, spatial, temporal) {
        const ret = wasm.rtplayerfilter_new(dependency_descriptor_id, spatial, temporal);
        this.__wbg_ptr = ret >>> 0;
        RtpLayerFilterFinalization.register(this, this.__wbg_ptr, this);
        return this;
    }
    /**
     * The packet to forward (renumbered), or `None` to drop it.
     * # Errors
     * A packet that does not parse.
     * @param {Uint8Array} packet
     * @returns {Uint8Array | undefined}
     */
    filter(packet) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passArray8ToWasm0(packet, wasm.__wbindgen_export);
            const len0 = WASM_VECTOR_LEN;
            wasm.rtplayerfilter_filter(retptr, this.__wbg_ptr, ptr0, len0);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            var r3 = getDataViewMemory0().getInt32(retptr + 4 * 3, true);
            if (r3) {
                throw takeObject(r2);
            }
            let v2;
            if (r0 !== 0) {
                v2 = getArrayU8FromWasm0(r0, r1).slice();
                wasm.__wbindgen_export3(r0, r1 * 1, 1);
            }
            return v2;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
}
if (Symbol.dispose) RtpLayerFilter.prototype[Symbol.dispose] = RtpLayerFilter.prototype.free;

const RtpReceiverFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_rtpreceiver_free(ptr >>> 0, 1));
/**
 * Turns RTP packets into units for `BrowserDecoder::decode`.
 */
export class RtpReceiver {

    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        RtpReceiverFinalization.unregister(this);
        return ptr;
    }

    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_rtpreceiver_free(ptr, 0);
    }
    /**
     * Frames found lost or undecodable since the last call, by frame
     * number, for loss reports to the encoder.
     * @returns {Float64Array}
     */
    lost_frames() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.rtpreceiver_lost_frames(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var v1 = getArrayF64FromWasm0(r0, r1).slice();
            wasm.__wbindgen_export3(r0, r1 * 8, 8);
            return v1;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Packets that arrived after their place was given up.
     * @returns {number}
     */
    get late_packets() {
        const ret = wasm.rtpreceiver_late_packets(this.__wbg_ptr);
        return ret;
    }
    /**
     * Packets declared lost (their gap outlived the reorder window).
     * @returns {number}
     */
    get lost_packets() {
        const ret = wasm.rtpreceiver_lost_packets(this.__wbg_ptr);
        return ret;
    }
    /**
     * Units (or their layer frames) not delivered.
     * @returns {number}
     */
    get dropped_units() {
        const ret = wasm.rtpreceiver_dropped_units(this.__wbg_ptr);
        return ret;
    }
    /**
     * True once after decoding stopped for want of a key frame: ask the
     * sender for one (a PLI or FIR).
     * @returns {boolean}
     */
    keyframe_needed() {
        const ret = wasm.rtpreceiver_keyframe_needed(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * Playout deadline (the page's jitter buffer): packets of RTP
     * timestamp `timestamp` or older are due, and a gap before one of
     * them is loss now.
     * @param {number} timestamp
     */
    set_playout_deadline(timestamp) {
        wasm.rtpreceiver_set_playout_deadline(this.__wbg_ptr, timestamp);
    }
    /**
     * Whether the last popped unit is a key unit.
     * @returns {boolean}
     */
    key() {
        const ret = wasm.rtpreceiver_key(this.__wbg_ptr);
        return ret !== 0;
    }
    /**
     * A receiver for `codec` ("h264", "hevc", "vvc", "av1", "vp9").
     * `dependency_descriptor_id`: the negotiated extension id of the
     * Dependency Descriptor (0: none). `deliver_after_loss`: keep
     * delivering after a loss instead of waiting for a key frame.
     * # Errors
     * Rejects other codec names.
     * @param {string} codec
     * @param {number} dependency_descriptor_id
     * @param {boolean} deliver_after_loss
     */
    constructor(codec, dependency_descriptor_id, deliver_after_loss) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passStringToWasm0(codec, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            const len0 = WASM_VECTOR_LEN;
            wasm.rtpreceiver_new(retptr, ptr0, len0, dependency_descriptor_id, deliver_after_loss);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            this.__wbg_ptr = r0 >>> 0;
            RtpReceiverFinalization.register(this, this.__wbg_ptr, this);
            return this;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * The next unit for `BrowserDecoder::decode`, if one is ready.
     * @returns {Uint8Array | undefined}
     */
    pop() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.rtpreceiver_pop(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            let v1;
            if (r0 !== 0) {
                v1 = getArrayU8FromWasm0(r0, r1).slice();
                wasm.__wbindgen_export3(r0, r1 * 1, 1);
            }
            return v1;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Take one RTP packet (header included), in any order.
     * # Errors
     * A malformed packet (it is dropped; the stream goes on).
     * @param {Uint8Array} packet
     */
    push(packet) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passArray8ToWasm0(packet, wasm.__wbindgen_export);
            const len0 = WASM_VECTOR_LEN;
            wasm.rtpreceiver_push(retptr, this.__wbg_ptr, ptr0, len0);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * End of stream: release what is held for reordering.
     */
    flush() {
        wasm.rtpreceiver_flush(this.__wbg_ptr);
    }
    /**
     * Packets accepted so far.
     * @returns {number}
     */
    get packets() {
        const ret = wasm.rtpreceiver_packets(this.__wbg_ptr);
        return ret;
    }
    /**
     * The frame numbers of the last popped unit's layer frames, when its
     * packets carry them (the Dependency Descriptor's 16-bit numbers): the
     * encoder's frame numbers modulo 2^16, which a receiver acknowledges
     * (`BrowserEncoder::acknowledge_frame`).
     * @returns {Float64Array}
     */
    frame_ids() {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.rtpreceiver_frame_ids(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var v1 = getArrayF64FromWasm0(r0, r1).slice();
            wasm.__wbindgen_export3(r0, r1 * 8, 8);
            return v1;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * RTP timestamp of the last popped unit.
     * @returns {number}
     */
    timestamp() {
        const ret = wasm.rtpreceiver_timestamp(this.__wbg_ptr);
        return ret >>> 0;
    }
}
if (Symbol.dispose) RtpReceiver.prototype[Symbol.dispose] = RtpReceiver.prototype.free;

const RtpSenderFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_rtpsender_free(ptr >>> 0, 1));
/**
 * Turns a `BrowserEncoder`'s units into RTP packets.
 */
export class RtpSender {

    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        RtpSenderFinalization.unregister(this);
        return ptr;
    }

    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_rtpsender_free(ptr, 0);
    }
    /**
     * Spatial id of packet `index`'s frame.
     * @param {number} index
     * @returns {number}
     */
    packet_spatial_id(index) {
        const ret = wasm.rtpsender_packet_spatial_id(this.__wbg_ptr, index);
        return ret;
    }
    /**
     * Temporal id of packet `index`'s frame.
     * @param {number} index
     * @returns {number}
     */
    packet_temporal_id(index) {
        const ret = wasm.rtpsender_packet_temporal_id(this.__wbg_ptr, index);
        return ret;
    }
    /**
     * A sender for `codec` ("h264", "hevc", "vvc", "av1", "vp9"), with
     * RTP packets of at most `mtu` bytes. `dependency_descriptor_id`: the
     * extension id of the Dependency Descriptor (0: none; any format may
     * carry it, which gives every codec frame numbers and dependencies).
     * # Errors
     * Other codec names, an extension id outside 1-14, a tiny MTU.
     * @param {string} codec
     * @param {number} mtu
     * @param {number} dependency_descriptor_id
     */
    constructor(codec, mtu, dependency_descriptor_id) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passStringToWasm0(codec, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            const len0 = WASM_VECTOR_LEN;
            wasm.rtpsender_new(retptr, ptr0, len0, mtu, dependency_descriptor_id);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            this.__wbg_ptr = r0 >>> 0;
            RtpSenderFinalization.register(this, this.__wbg_ptr, this);
            return this;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Packet `index` of the latest [`Self::packetize`] (empty past the end).
     * @param {number} index
     * @returns {Uint8Array}
     */
    packet(index) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.rtpsender_packet(retptr, this.__wbg_ptr, index);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var v1 = getArrayU8FromWasm0(r0, r1).slice();
            wasm.__wbindgen_export3(r0, r1 * 1, 1);
            return v1;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Packetize `unit`, the packet `encoder` just returned for a frame
     * captured at `timestamp_us` (microseconds), with the encoder's layer
     * information; returns the packet count (0 for a held or dropped
     * frame), read with [`Self::packet`].
     * # Errors
     * A unit that does not parse as its format.
     * @param {BrowserEncoder} encoder
     * @param {Uint8Array} unit
     * @param {number} timestamp_us
     * @returns {number}
     */
    packetize(encoder, unit, timestamp_us) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            _assertClass(encoder, BrowserEncoder);
            const ptr0 = passArray8ToWasm0(unit, wasm.__wbindgen_export);
            const len0 = WASM_VECTOR_LEN;
            wasm.rtpsender_packetize(retptr, this.__wbg_ptr, encoder.__wbg_ptr, ptr0, len0, timestamp_us);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            return r0 >>> 0;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
}
if (Symbol.dispose) RtpSender.prototype[Symbol.dispose] = RtpSender.prototype.free;

const SourceFrameFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_sourceframe_free(ptr >>> 0, 1));
/**
 * A source frame converted for one view: the encoder's input picture
 * (`BrowserEncoder::encode`) and, packed, the reference the decode worker
 * scores and the page shows as the original.
 */
export class SourceFrame {

    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        SourceFrameFinalization.unregister(this);
        return ptr;
    }

    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_sourceframe_free(ptr, 0);
    }
    /**
     * Fill the frame from a `width` x `height` YUV picture in `data`, laid
     * out as `WebCodecs` `VideoFrame.copyTo` reports it: `layout` holds each
     * plane's byte offset and stride (`[offset, stride, ...]`); `format` is
     * its `VideoPixelFormat` (`I420`, `I420A` or `NV12`) and `colour` its
     * matrix and range (`bt601`, `bt709`, `bt601-full`, `bt709-full`).
     * # Errors
     * Rejects other formats or colours, and layouts that do not fit `data`.
     * @param {Uint8Array} data
     * @param {string} format
     * @param {string} colour
     * @param {number} width
     * @param {number} height
     * @param {Uint32Array} layout
     */
    from_planes(data, format, colour, width, height, layout) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passArray8ToWasm0(data, wasm.__wbindgen_export);
            const len0 = WASM_VECTOR_LEN;
            const ptr1 = passStringToWasm0(format, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            const len1 = WASM_VECTOR_LEN;
            const ptr2 = passStringToWasm0(colour, wasm.__wbindgen_export, wasm.__wbindgen_export2);
            const len2 = WASM_VECTOR_LEN;
            const ptr3 = passArray32ToWasm0(layout, wasm.__wbindgen_export);
            const len3 = WASM_VECTOR_LEN;
            wasm.sourceframe_from_planes(retptr, this.__wbg_ptr, ptr0, len0, ptr1, len1, ptr2, len2, width, height, ptr3, len3);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * Byte count of `packed`.
     * @returns {number}
     */
    get packed_length() {
        const ret = wasm.sourceframe_packed_length(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * An empty (black, BT.601) frame of the view size.
     * # Errors
     * Rejects sizes the encoders refuse (`BrowserEncoder::new`).
     * @param {number} width
     * @param {number} height
     */
    constructor(width, height) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.sourceframe_new(retptr, width, height);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            var r2 = getDataViewMemory0().getInt32(retptr + 4 * 2, true);
            if (r2) {
                throw takeObject(r1);
            }
            this.__wbg_ptr = r0 >>> 0;
            SourceFrameFinalization.register(this, this.__wbg_ptr, this);
            return this;
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
    /**
     * The colour (`from_planes` names) of the samples.
     * @returns {string}
     */
    get colour() {
        let deferred1_0;
        let deferred1_1;
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            wasm.sourceframe_colour(retptr, this.__wbg_ptr);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            deferred1_0 = r0;
            deferred1_1 = r1;
            return getStringFromWasm0(r0, r1);
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
            wasm.__wbindgen_export3(deferred1_0, deferred1_1, 1);
        }
    }
    /**
     * Pack the frame as I420 (Y, then Cb, then Cr, rows without padding) in
     * a buffer this frame reuses and return its byte offset in the module's
     * WASM memory, read as for `BrowserDecoder::rgba_frame`
     * (`packed_length` bytes).
     * @returns {number}
     */
    packed() {
        const ret = wasm.sourceframe_packed(this.__wbg_ptr);
        return ret >>> 0;
    }
    /**
     * Fill the frame from packed RGBA of the view size (already letterboxed
     * by the page's canvas), as limited-range BT.601.
     * # Errors
     * Rejects input whose byte count differs from the view size.
     * @param {Uint8Array} rgba
     */
    from_rgba(rgba) {
        try {
            const retptr = wasm.__wbindgen_add_to_stack_pointer(-16);
            const ptr0 = passArray8ToWasm0(rgba, wasm.__wbindgen_export);
            const len0 = WASM_VECTOR_LEN;
            wasm.sourceframe_from_rgba(retptr, this.__wbg_ptr, ptr0, len0);
            var r0 = getDataViewMemory0().getInt32(retptr + 4 * 0, true);
            var r1 = getDataViewMemory0().getInt32(retptr + 4 * 1, true);
            if (r1) {
                throw takeObject(r0);
            }
        } finally {
            wasm.__wbindgen_add_to_stack_pointer(16);
        }
    }
}
if (Symbol.dispose) SourceFrame.prototype[Symbol.dispose] = SourceFrame.prototype.free;

const EXPECTED_RESPONSE_TYPES = new Set(['basic', 'cors', 'default']);

async function __wbg_load(module, imports) {
    if (typeof Response === 'function' && module instanceof Response) {
        if (typeof WebAssembly.instantiateStreaming === 'function') {
            try {
                return await WebAssembly.instantiateStreaming(module, imports);

            } catch (e) {
                const validResponse = module.ok && EXPECTED_RESPONSE_TYPES.has(module.type);

                if (validResponse && module.headers.get('Content-Type') !== 'application/wasm') {
                    console.warn("`WebAssembly.instantiateStreaming` failed because your server does not serve Wasm with `application/wasm` MIME type. Falling back to `WebAssembly.instantiate` which is slower. Original error:\n", e);

                } else {
                    throw e;
                }
            }
        }

        const bytes = await module.arrayBuffer();
        return await WebAssembly.instantiate(bytes, imports);

    } else {
        const instance = await WebAssembly.instantiate(module, imports);

        if (instance instanceof WebAssembly.Instance) {
            return { instance, module };

        } else {
            return instance;
        }
    }
}

function __wbg_get_imports() {
    const imports = {};
    imports.wbg = {};
    imports.wbg.__wbg___wbindgen_throw_b855445ff6a94295 = function(arg0, arg1) {
        throw new Error(getStringFromWasm0(arg0, arg1));
    };
    imports.wbg.__wbindgen_cast_2241b6af4c4b2941 = function(arg0, arg1) {
        // Cast intrinsic for `Ref(String) -> Externref`.
        const ret = getStringFromWasm0(arg0, arg1);
        return addHeapObject(ret);
    };
    imports.wbg.__wbindgen_object_drop_ref = function(arg0) {
        takeObject(arg0);
    };

    return imports;
}

function __wbg_finalize_init(instance, module) {
    wasm = instance.exports;
    __wbg_init.__wbindgen_wasm_module = module;
    cachedDataViewMemory0 = null;
    cachedFloat64ArrayMemory0 = null;
    cachedUint16ArrayMemory0 = null;
    cachedUint32ArrayMemory0 = null;
    cachedUint8ArrayMemory0 = null;



    return wasm;
}

function initSync(module) {
    if (wasm !== undefined) return wasm;


    if (typeof module !== 'undefined') {
        if (Object.getPrototypeOf(module) === Object.prototype) {
            ({module} = module)
        } else {
            console.warn('using deprecated parameters for `initSync()`; pass a single object instead')
        }
    }

    const imports = __wbg_get_imports();

    if (!(module instanceof WebAssembly.Module)) {
        module = new WebAssembly.Module(module);
    }

    const instance = new WebAssembly.Instance(module, imports);

    return __wbg_finalize_init(instance, module);
}

async function __wbg_init(module_or_path) {
    if (wasm !== undefined) return wasm;


    if (typeof module_or_path !== 'undefined') {
        if (Object.getPrototypeOf(module_or_path) === Object.prototype) {
            ({module_or_path} = module_or_path)
        } else {
            console.warn('using deprecated parameters for the initialization function; pass a single object instead')
        }
    }

    if (typeof module_or_path === 'undefined') {
        module_or_path = new URL('nc_web_bg.wasm', import.meta.url);
    }
    const imports = __wbg_get_imports();

    if (typeof module_or_path === 'string' || (typeof Request === 'function' && module_or_path instanceof Request) || (typeof URL === 'function' && module_or_path instanceof URL)) {
        module_or_path = fetch(module_or_path);
    }

    const { instance, module } = await __wbg_load(await module_or_path, imports);

    return __wbg_finalize_init(instance, module);
}

export { initSync };
export default __wbg_init;
