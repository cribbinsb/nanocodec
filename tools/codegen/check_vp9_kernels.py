#!/usr/bin/env python3
"""Verify VP9 Rust test goldens against original pinned libvpx C routines.

Usage: python3 tools/codegen/check_vp9_kernels.py --source /path/to/libvpx-v1.16.0

Requires git and a C99 compiler (CC or --cc). No network, full anchor build,
Rust build, retained video or generated repository files. Reference functions
are extracted unchanged from the exact git commit; small C harnesses supply
explicit type/configuration declarations and input fixtures. The transform
oracle uses libvpx's high-bit-depth-build coefficient types with its 8-bit
transform functions, as the installed reference does. Filter masks describe
our fixed8/TX4 and TX8-luma/no-delta subsets. Expected outputs are read directly from
Rust tests, so there is no second copy of golden vectors to drift.
"""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile

COMMIT = "1024874c5919305883187e2953de8fcb4c3d7fa6"
ROOT = Path(__file__).resolve().parents[2]
COMMON = """#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>
#include <assert.h>
#define INLINE inline
"""


def section(source: str, start: str, end: str) -> str:
    begin = source.index(start)
    return source[begin:source.index(end, begin)]


def function(source: str, name: str) -> str:
    """Extract one unchanged function, with its original declaration."""
    match = re.search(r"(?:static )?(?:INLINE )?(?:void|int8_t|tran_high_t) "
                      + re.escape(name) + r"\(", source)
    if match is None:
        raise ValueError(f"reference function missing: {name}")
    begin = match.start()
    end = source.index("{", begin) + 1
    depth = 1
    while depth:
        depth += (source[end] == "{") - (source[end] == "}")
        end += 1
    return source[begin:end] + "\n"


def declaration(source: str, pattern: str) -> str:
    match = re.search(pattern, source, re.S)
    if match is None:
        raise ValueError(f"reference declaration missing: {pattern}")
    return match.group() + "\n"


class Reference:
    def __init__(self, root: Path):
        self.root = root
        head = subprocess.check_output(["git", "-C", str(root), "rev-parse", "HEAD"], text=True).strip()
        if head != COMMIT:
            raise ValueError(f"requires libvpx {COMMIT}, found {head}")
        self.cache: dict[str, str] = {}

    def read(self, path: str) -> str:
        # Read committed bytes even if a caller's checkout has local changes.
        if path not in self.cache:
            self.cache[path] = subprocess.check_output(
                ["git", "-C", str(self.root), "show", f"{COMMIT}:{path}"], text=True)
        return self.cache[path]


def numbers(text: str) -> list[int]:
    return [int(value.replace("_", ""), 0) if "x" in value else int(value.replace("_", ""))
            for value in re.findall(r"-?(?:0x[0-9a-fA-F_]+|[0-9][0-9_]*)", text)]


def rust_array(module: str, name: str) -> list[int]:
    source = (ROOT / "crates/nc-vp9/src" / module).read_text()
    assignment = re.search(r"(?:let|const) " + name + r"(?:\s*:[^=]+)?\s*=\s*\[", source)
    if assignment is None:
        raise ValueError(f"Rust golden missing: {module}:{name}")
    begin = assignment.end()
    end, depth = begin, 1
    while depth:
        depth += (source[end] == "[") - (source[end] == "]")
        end += 1
    return numbers(source[begin:end-1])


def run(code: str, cc: str, directory: Path, name: str) -> bytes:
    source, binary = directory / f"{name}.c", directory / name
    source.write_text(COMMON + code)
    subprocess.run(["nice", "-n", "19", cc, "-std=c99", "-O2", str(source), "-o", str(binary)], check=True)
    return subprocess.check_output([str(binary)])


def require_equal(name: str, actual: list[int], expected: list[int]) -> None:
    if actual != expected:
        mismatch = next((i for i, (a, b) in enumerate(zip(actual, expected)) if a != b),
                        min(len(actual), len(expected)))
        raise ValueError(f"{name}: reference differs at item {mismatch}; "
                         f"lengths reference={len(actual)} Rust={len(expected)}")
    print(f"PASS {name}: {len(expected)} golden values")

MOTION_PREFIX = r"""#define VPX_NO_UNSIGNED_SHIFT_CHECK
#define CONFIG_BITSTREAM_DEBUG 0
typedef uint8_t vpx_prob;
typedef int8_t vpx_tree_index;
#define TREE_SIZE(x) (2*((x)-1))
"""

MOTION_CASES = r"""
int main(void) {
 uint8_t output[10000]; vpx_writer w; vpx_start_encode(&w,output,sizeof(output)); vp9_entropy_mv_init();
 const int values[]={0,2,-2,6,-8,14,16,18,-32,64,128,256,512,1024,2048,4096,8192,16382};
 for (unsigned i=0;i<sizeof(values)/sizeof(values[0]);++i) {
  const int row=values[i], col=(i%3)?-values[i]:0;
  const int joint=(row?2:0)+(col?1:0);
  vp9_write_token(&w,vp9_mv_joint_tree,default_nmv_context.joints,&mv_joint_encodings[joint]);
  if(row) encode_mv_component(&w,row,&default_nmv_context.comps[0],0);
  if(col) encode_mv_component(&w,col,&default_nmv_context.comps[1],0);
 }
 if(vpx_stop_encode(&w))return 1;
 return fwrite(output,1,w.pos,stdout)!=w.pos;
}
"""

HYBRID_PREFIX = r"""typedef int32_t tran_low_t;
typedef int64_t tran_high_t;
typedef int16_t tran_coef_t;
typedef void (*transform_1d)(const tran_low_t *,tran_low_t *);
typedef struct {transform_1d cols,rows;} transform_2d;
#define DCT_DCT 0
#define ROUND_POWER_OF_TWO(value,n) (((value)+(1<<((n)-1)))>>(n))
#define WRAPLOW(x) ((int16_t)(x))
#define fdct_round_shift(x) ROUND_POWER_OF_TWO(x,14)
#define dct_const_round_shift(x) ROUND_POWER_OF_TWO(x,14)
static uint8_t clip_pixel_add(uint8_t a,int32_t b){int v=a+b;return v<0?0:v>255?255:v;}
"""

HYBRID_CASES = r"""int main(void){
 const int16_t input[16]={17,-23,55,-101,37,0,-7,85,-92,41,5,-64,3,72,-18,29};
 const tran_low_t coeff[16]={45,-31,17,-9,83,-22,6,33,-66,14,-20,7,11,-3,24,-40};
 for(int type=0;type<4;type++){
  tran_low_t out[16];vp9_fht4x4_c(input,out,4,type);
  for(int i=0;i<16;i++) printf("%d,",out[i]);puts("");
  uint8_t pixels[16];memset(pixels,128,16);vp9_iht4x4_16_add_c(coeff,pixels,4,type);
  for(int i=0;i<16;i++) printf("%d,",(int)pixels[i]-128);puts("");
 }
}"""

FILTER_PREFIX = r"""#define CONFIG_VP9_HIGHBITDEPTH 0
#define ROUND_POWER_OF_TWO(v,n) (((v)+(1<<((n)-1)))>>(n))
#define clamp(x,a,b) ((x)<(a)?(a):(x)>(b)?(b):(x))
#define vp9_zero(x) memset(&(x),0,sizeof(x))
#define TX_SIZES 4
#define TX_4X4 0
#define TX_8X8 1
#define TX_16X16 2
#define TX_32X32 3
#define MI_BLOCK_SIZE 8
#define SIMD_WIDTH 16
#define MAX_LOOP_FILTER 63
typedef struct {uint8_t mblim[16],lim[16],hev_thr[16];} loop_filter_thresh;
typedef struct {loop_filter_thresh lfthr[64];} loop_filter_info_n;
typedef struct {uint64_t left_y[4],above_y[4],int_4x4_y;uint16_t left_uv[4],above_uv[4],int_4x4_uv;uint8_t lfl_y[64];} LOOP_FILTER_MASK;
typedef struct {int mi_rows,mi_cols;loop_filter_info_n lf_info;} VP9_COMMON;
struct buf_2d {uint8_t *buf;int stride;};
struct macroblockd_plane {struct buf_2d dst;int subsampling_x,subsampling_y;};
"""

FILTER_CASES = r"""
static uint8_t pixels[3][192*192];
static int skipped(int row,int col,int kind){return kind && ((row*7+col*3)%5<2);}
int main(void){
 const int sizes[][2]={{8,8},{16,16},{72,40},{128,72}};
 for(int size=0;size<4;size++)for(int kind=0;kind<2;kind++)for(int sh=0;sh<2;sh++){
  const int w=sizes[size][0],h=sizes[size][1],level=sh?63:24,sharp=sh?7:0;
  VP9_COMMON cm={0};cm.mi_rows=h/8;cm.mi_cols=w/8;update_sharpness(&cm.lf_info,sharp);
  for(int i=0;i<64;i++)memset(cm.lf_info.lfthr[i].hev_thr,i>>4,16);
  for(int p=0;p<3;p++)for(int y=0;y<192;y++)for(int x=0;x<192;x++){
   int pw=w>>(p!=0),ph=h>>(p!=0),xx=x<pw?x:pw-1,yy=y<ph?y:ph-1;
   pixels[p][y*192+x]=80+((xx/4*3+yy/4*5+p*7)%80)+(xx+yy)%2;
  }
  for(int sy=0;sy<h;sy+=64)for(int sx=0;sx<w;sx+=64){
   LOOP_FILTER_MASK mask={0};
   for(int y=0;y<8 && sy/8+y<cm.mi_rows;y++)for(int x=0;x<8 && sx/8+x<cm.mi_cols;x++){
    int idx=y*8+x;uint64_t bit=UINT64_C(1)<<idx;
    mask.left_y[0]|=bit;mask.above_y[0]|=bit;mask.lfl_y[idx]=level;
    if(!skipped(sy/8+y,sx/8+x,kind))mask.int_4x4_y|=bit;
    if(!(x&1) && !(y&1)){
     uint16_t uvbit=1<<((y/2)*4+x/2);mask.left_uv[0]|=uvbit;mask.above_uv[0]|=uvbit;
     if(!skipped(sy/8+y,sx/8+x,kind))mask.int_4x4_uv|=uvbit;
    }
   }
   vp9_adjust_mask(&cm,sy/8,sx/8,&mask);
   for(int p=0;p<3;p++){
    int ss=p!=0;struct macroblockd_plane plane={{pixels[p]+(sy>>ss)*192+(sx>>ss),192},ss,ss};
    if(ss)vp9_filter_block_plane_ss11(&cm,&plane,sy/8,&mask);
    else vp9_filter_block_plane_ss00(&cm,&plane,sy/8,&mask);
   }
  }
  printf("%d %d %d %d: ",w,h,kind,sharp);
  for(int p=0;p<3;p++){
   uint64_t hash=UINT64_C(14695981039346656037);
   for(int y=0;y<(h>>(p!=0));y++)for(int x=0;x<(w>>(p!=0));x++)hash=(hash^pixels[p][y*192+x])*UINT64_C(1099511628211);
   printf("0x%016llx,",(unsigned long long)hash);
  }puts("");
 }
}
"""

def mixed_filter_cases() -> str:
    # Full 16x16 groups alternate with four 8x8 blocks. Border fragments stay8.
    code = FILTER_CASES.replace('static int skipped',
        'static int large(int row,int col,int w,int h){return (row/2*2+1)*8<h && (col/2*2+1)*8<w && ((row/2+col/2)%3!=1); }\nstatic int skipped')
    start = code.index('    mask.left_y[0]|=bit;')
    end = code.index('   }\n   vp9_adjust_mask', start)
    code = code[:start] + r"""
    int row=sy/8+y,col=sx/8+x,big=large(row,col,w,h);
    int skip=skipped(big?row/2*2:row,big?col/2*2:col,kind);
    if(!big || !(x&1) || !skip)mask.left_y[1]|=bit;
    if(!big || !(y&1) || !skip)mask.above_y[1]|=bit;
    mask.lfl_y[idx]=level;
    if(!(x&1) && !(y&1)){
     uint16_t uvbit=1<<((y/2)*4+x/2);
     mask.left_uv[big]|=uvbit;mask.above_uv[big]|=uvbit;
     if(!big && !skip)mask.int_4x4_uv|=uvbit;
    }
""" + code[end:]
    return code


PREDICTION_PREFIX = r"""static uint8_t clip_pixel(int v){return v<0?0:v>255?255:v;}
"""

PREDICTION_CASES = r"""
int main(void){
 uint8_t picture[32*32];for(int y=0;y<32;y++)for(int x=0;x<32;x++)picture[y*32+x]=(x*37+y*67+x*y*7)%256;
 for(int bs=4;bs<=8;bs+=4)for(int y=0;y<=8;y+=8)for(int x=0;x<=8;x+=8){
  uint8_t a[9],l[8],out[64];uint8_t *above=a+1;
  for(int i=0;i<bs;i++){above[i]=y?picture[(y-1)*32+x+i]:127;l[i]=x?picture[(y+i)*32+x-1]:129;}
  above[-1]=y?(x?picture[(y-1)*32+x-1]:129):127;
  printf("%d,%d,%d: ",bs,x,y);
  for(int mode=0;mode<4;mode++){
   if(mode==0){if(x&&y)dc_predictor(out,bs,bs,above,l);else if(x)dc_left_predictor(out,bs,bs,above,l);else if(y)dc_top_predictor(out,bs,bs,above,l);else dc_128_predictor(out,bs,bs,above,l);}
   if(mode==1)v_predictor(out,bs,bs,above,l);
   if(mode==2)h_predictor(out,bs,bs,above,l);
   if(mode==3)tm_predictor(out,bs,bs,above,l);
   uint64_t hash=UINT64_C(14695981039346656037);for(int i=0;i<bs*bs;i++)hash=(hash^out[i])*UINT64_C(1099511628211);
   printf("0x%016llx,",(unsigned long long)hash);
  }puts("");
 }
}
"""

FILTER_LINE_CASES = r"""
int main(void){
 uint32_t state=0x52f19ab3;uint64_t hash=UINT64_C(14695981039346656037);
 for(int i=0;i<20000;i++){
  uint8_t p[8];state^=state<<13;state^=state>>17;state^=state<<5;int base=state&255;
  for(int j=0;j<8;j++){
   state^=state<<13;state^=state>>17;state^=state<<5;
   int offset=(i%3)?(int)(state%33)-16:(j<4?state%2:8+state%2);
   p[j]=clamp(base+offset,0,255);
  }
  int level=i%64, sharp=(i/64)%8;loop_filter_info_n info;update_sharpness(&info,sharp);
  int lim=info.lfthr[level].lim[0],blim=info.lfthr[level].mblim[0];
  int8_t mask=filter_mask(lim,blim,p[0],p[1],p[2],p[3],p[4],p[5],p[6],p[7]);
  if(i&1){int8_t flat=flat_mask4(1,p[0],p[1],p[2],p[3],p[4],p[5],p[6],p[7]);filter8(mask,level>>4,flat,p,p+1,p+2,p+3,p+4,p+5,p+6,p+7);}
  else filter4(mask,level>>4,p+2,p+3,p+4,p+5);
  for(int j=0;j<8;j++)hash=(hash^p[j])*UINT64_C(1099511628211);
 }
 printf("0x%016llx\n",(unsigned long long)hash);
}
"""

def motion_source(ref: Reference) -> str:
    header = ref.read('vpx_dsp/bitwriter.h')
    entropy = ref.read('vp9/common/vp9_entropymv.h')
    tree_header = ref.read('vp9/encoder/vp9_treewriter.h')
    code = MOTION_PREFIX
    code += section(header, 'typedef struct vpx_writer', '} vpx_writer;') + '} vpx_writer;\n'
    code += declaration(ref.read('vpx_dsp/prob.c'), r'const uint8_t vpx_norm\[256\] = \{.*?\};')
    code += section(header, 'static INLINE VPX_NO_UNSIGNED_SHIFT_CHECK void vpx_write(', '#define vpx_write_prob')
    source = ref.read('vpx_dsp/bitwriter.c')
    code += source[source.index('void vpx_start_encode'):]
    code += section(entropy, '#define MV_JOINTS', 'static INLINE int mv_joint_vertical')
    code += section(entropy, '#define MV_CLASSES', 'extern const vpx_tree_index')
    code += section(entropy, 'typedef struct {', '} nmv_context;') + '} nmv_context;\n'
    code += section(ref.read('vp9/common/vp9_entropymv.c'),
                    'const vpx_tree_index vp9_mv_joint_tree', 'static void inc_mv_component')
    code += section(tree_header, 'struct vp9_token', '#ifdef __cplusplus')
    code += section(ref.read('vp9/encoder/vp9_treewriter.c'),
                    'static void tree2tok', 'static unsigned int convert_distribution')
    code += section(ref.read('vp9/encoder/vp9_encodemv.c'),
                    'static struct vp9_token', 'static void build_nmv_component_cost_table')
    return code + MOTION_CASES


def inter_mode_source(ref: Reference) -> str:
    code = motion_source(ref).removesuffix(MOTION_CASES)
    code += "\n#define INTER_MODES 4\n#define INTER_MODE_CONTEXTS 7\n"
    code += "enum { NEARESTMV=10, NEARMV, ZEROMV, NEWMV };\n#define INTER_OFFSET(x) ((x)-NEARESTMV)\n"
    source = ref.read('vp9/common/vp9_entropymode.c')
    code += declaration(source, r'static const vpx_prob\s+default_inter_mode_probs.*?\};')
    code += declaration(source, r'const vpx_tree_index vp9_inter_mode_tree.*?\};')
    return code + r"""
int main(void) {
  uint8_t output[10000]; vpx_writer w;
  struct vp9_token tokens[4]; vp9_tokens_from_tree(tokens, vp9_inter_mode_tree);
  vpx_start_encode(&w, output, sizeof(output));
  for(int context=0;context<7;++context) {
    const int modes[]={NEARESTMV,ZEROMV,NEWMV};
    for(int i=0;i<3;++i) {
      vp9_write_token(&w,vp9_inter_mode_tree,default_inter_mode_probs[context],
                      &tokens[INTER_OFFSET(modes[i])]);
    }
  }
  vpx_stop_encode(&w); fwrite(output,1,w.pos,stdout);
}
"""


def hybrid_source(ref: Reference) -> str:
    forward = ref.read('vp9/encoder/vp9_dct.c')
    inverse = ref.read('vpx_dsp/inv_txfm.c')
    code = HYBRID_PREFIX
    for name in ['cospi_8_64', 'cospi_16_64', 'cospi_24_64',
                 'sinpi_1_9', 'sinpi_2_9', 'sinpi_3_9', 'sinpi_4_9']:
        code += declaration(ref.read('vpx_dsp/txfm_common.h'),
                            r'static const tran_coef_t ' + name + r' = .*?;')
    code += function(forward, 'fdct4') + function(forward, 'fadst4')
    code += function(ref.read('vpx_dsp/fwd_txfm.c'), 'vpx_fdct4x4_c')
    code += declaration(forward, r'static const transform_2d FHT_4\[\] = \{.*?\};')
    code += function(forward, 'vp9_fht4x4_c')
    code += function(inverse, 'iadst4_c') + function(inverse, 'idct4_c')
    code += function(ref.read('vp9/common/vp9_idct.c'), 'vp9_iht4x4_16_add_c')
    return code + HYBRID_CASES


def filter_source(ref: Reference) -> str:
    dsp = ref.read('vpx_dsp/loopfilter.c')
    scheduling = ref.read('vp9/common/vp9_loopfilter.c')
    code = FILTER_PREFIX
    begin = dsp.index('static INLINE int8_t signed_char_clamp')
    end = dsp.index('#if CONFIG_VP9_HIGHBITDEPTH', dsp.index('void vpx_lpf_vertical_16_c'))
    code += dsp[begin:end]
    for orientation in ['vertical', 'horizontal']:
        for width in [4, 8, 16]:
            for suffix in ['', '_dual']:
                name = f'vpx_lpf_{orientation}_{width}{suffix}'
                code += f'\n#define {name} {name}_c\n'
    for name in ['left_border', 'above_border', 'left_border_uv', 'above_border_uv']:
        code += declaration(scheduling, r'static const uint(?:64|16)_t ' + name + r' = .*?;')
    for name in ['update_sharpness', 'filter_selectively_vert_row2', 'filter_selectively_horiz',
                 'vp9_adjust_mask', 'vp9_filter_block_plane_ss00', 'vp9_filter_block_plane_ss11']:
        code += function(scheduling, name)
    return code


def prediction_source(ref: Reference) -> str:
    source = ref.read('vpx_dsp/intrapred.c')
    code = PREDICTION_PREFIX
    for name in ['v_predictor', 'h_predictor', 'tm_predictor', 'dc_128_predictor',
                 'dc_left_predictor', 'dc_top_predictor', 'dc_predictor']:
        code += function(source, name)
    return code + PREDICTION_CASES


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', type=Path, required=True)
    parser.add_argument('--cc', default=os.environ.get('CC', 'cc'), help='C99 compiler executable')
    args = parser.parse_args()
    ref = Reference(args.source.resolve())
    with tempfile.TemporaryDirectory(prefix='nc-vp9-kernel-oracles-') as temporary:
        directory = Path(temporary)
        actual = run(motion_source(ref), args.cc, directory, 'motion')
        require_equal('motion', list(actual), rust_array('motion.rs', 'expected'))

        actual = run(inter_mode_source(ref), args.cc, directory, 'inter-mode')
        require_equal('inter modes', list(actual), rust_array('diagnostics.rs', 'MODE_BYTES'))

        rows = run(hybrid_source(ref), args.cc, directory, 'hybrid').decode().splitlines()
        require_equal('hybrid forward', numbers('\n'.join(rows[::2])),
                      rust_array('hybrid.rs', 'forward_expected'))
        require_equal('hybrid inverse', numbers('\n'.join(rows[1::2])),
                      rust_array('hybrid.rs', 'inverse_expected'))

        filters = filter_source(ref)
        rows = run(filters + FILTER_CASES, args.cc, directory, 'filter').decode().splitlines()
        require_equal('filter frames', numbers('\n'.join(row.split(':')[1] for row in rows)),
                      rust_array('filter.rs', 'FRAME_HASHES'))
        tx8_cases = FILTER_CASES.replace('mask.left_y[0]|=bit;mask.above_y[0]|=bit;',
                                        'mask.left_y[1]|=bit;mask.above_y[1]|=bit;').replace(
            'if(!skipped(sy/8+y,sx/8+x,kind))mask.int_4x4_y|=bit;', '')
        rows = run(filters + tx8_cases, args.cc, directory, 'filter8').decode().splitlines()
        require_equal('filter TX8 frames', numbers('\n'.join(row.split(':')[1] for row in rows)),
                      rust_array('filter.rs', 'FRAME_HASHES_8'))
        rows = run(filters + mixed_filter_cases(), args.cc, directory, 'filter-mixed').decode().splitlines()
        require_equal('filter mixed8/16 TX8 frames', numbers('\n'.join(row.split(':')[1] for row in rows)),
                      rust_array('filter.rs', 'FRAME_HASHES_MIXED'))
        actual = numbers(run(filters + FILTER_LINE_CASES, args.cc, directory, 'filter-lines').decode())
        rust = (ROOT / 'crates/nc-vp9/src/filter.rs').read_text()
        golden = re.search(r'assert_eq!\(hash,\s*(0x[0-9a-f_]+)\);', rust)
        if golden is None:
            raise ValueError('filter line golden missing')
        require_equal('filter 20,000 lines', actual, numbers(golden[1]))

        rows = run(prediction_source(ref), args.cc, directory, 'prediction').decode().splitlines()
        require_equal('prediction', numbers('\n'.join(row.split(':')[1] for row in rows)),
                      rust_array('prediction.rs', 'HASHES'))
    print('All original-C goldens match. Run cargo test -p nc-vp9 to verify Rust against them.')


if __name__ == '__main__':
    main()
