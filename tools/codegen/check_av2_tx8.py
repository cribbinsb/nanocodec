#!/usr/bin/env python3
"""Original pinned AVM TX8 forward/inverse/dequant oracle, all nonzero qindices."""
import argparse
from pathlib import Path
import re
import subprocess
import tempfile
import check_av2_transform as tx

CASES=r'''
static uint64_t hash_values(uint64_t hash,const int *v) {
 for(int i=0;i<64;i++)hash=(hash^(uint32_t)v[i])*UINT64_C(1099511628211);
 return hash;
}
int main(void) {
 uint64_t hf=UINT64_C(14695981039346656037),hq=hf,hd=hf,hr=hf;
 for(int q=1;q<256;q++) for(int kind=0;kind<8;kind++) {
  int source[64],tmp[64],forward[64],levels[64],dq[64],recon[64];
  uint32_t state=q*7919+kind*104729;
  for(int i=0;i<64;i++) {
   state=state*1664525U+1013904223U;
   source[i]=kind==0?0:kind==1?255:kind==2?-255:kind==3?(i&1?255:-255):
     kind==4?(i==0?255:0):kind==5?(i==63?-255:0):(int)(state%511)-255;
  }
  fwd_txfm_dct2_size8_c(source,tmp,fwd_shift8[0],8,0,0);
  fwd_txfm_dct2_size8_c(tmp,forward,fwd_shift8[1],8,0,0);
  hf=hash_values(hf,forward);
  int step=av2_ac_quant_QTX(q,0,0,8);
  for(int i=0;i<64;i++) {
   int v=forward[i];levels[i]=(v<0?-1:1)*((abs(v)*8+step/2)/step);
   dq[i]=dequantize_level(abs(levels[i]),levels[i]<0,step);
  }
  hq=hash_values(hq,levels);hd=hash_values(hd,dq);
  inv_txfm_dct2_size8_c(dq,tmp,inv_shift8[0],8,0,0,-32768,32767);
  inv_txfm_dct2_size8_c(tmp,recon,inv_shift8[1],8,0,0,-256,255);
  hr=hash_values(hr,recon);
 }
 uint64_t extreme=UINT64_C(14695981039346656037);
 for(int q=1;q<256;q++) {
  int dq[64],tmp[64],out[64];
  for(int i=0;i<64;i++)dq[i]=dequantize_level(i%3==0?1048575:i%3==1?32767:1,i%2,av2_ac_quant_QTX(q,0,0,8));
  inv_txfm_dct2_size8_c(dq,tmp,inv_shift8[0],8,0,0,-32768,32767);
  inv_txfm_dct2_size8_c(tmp,out,inv_shift8[1],8,0,0,-256,255);
  extreme=hash_values(extreme,out);
 }
 printf("%llu,%llu,%llu,%llu,%llu\n",(unsigned long long)hf,(unsigned long long)hq,(unsigned long long)hd,(unsigned long long)hr,(unsigned long long)extreme);
}
'''

def main():
 p=argparse.ArgumentParser(description=__doc__);p.add_argument('--source',type=Path,required=True);p.add_argument('--emit',action='store_true');a=p.parse_args()
 code=tx.source(a.source).removesuffix(tx.CASES)
 def read(path):return subprocess.check_output(['git','-C',str(a.source),'show',tx.COMMIT+':'+path],text=True)
 code+='#include <stdlib.h>\n'
 code+=tx.declaration(read('av2/common/txb_common.c'),r'const int tx_kernel_dct2_size8\[TXFM_DIRECTIONS\]\[8\]\[8\] = \{.*?\};')
 code+=tx.function(read('av2/encoder/hybrid_fwd_txfm.c'),'fwd_txfm_dct2_size8_c')
 code+=tx.function(read('av2/common/idct.c'),'inv_txfm_dct2_size8_c')
 for direction in ['fwd','inv']:
  match=re.search(direction+r'_tx_shift\[TX_SIZES_ALL\]\[2\] = \{.*?\{[^}]+\}.*?\{([^}]+)\}',read('av2/common/common_data.h'),re.S)
  code+=f'const int {direction}_shift8[2] = {{{match[1]}}};\n'
 with tempfile.TemporaryDirectory(prefix='nc-av2-tx8-') as d:
  path=Path(d)/'oracle.c';path.write_text(code+CASES)
  subprocess.run(['cc','-O2','-std=c99',str(path),'-o',str(path.with_suffix(''))],check=True)
  actual=list(map(int,subprocess.check_output([str(path.with_suffix(''))],text=True).strip().split(',')))
 if a.emit: print(actual);return
 expected=tx.expected('TX8_HASHES')
 assert expected==actual,(expected,actual)
 print('PASS TX8 original C: 2040 residuals across all255lossy qindices +255clipped-level cases; five hashes')
if __name__=='__main__':main()
