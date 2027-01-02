from pathlib import Path
import subprocess,struct,sys
from concurrent.futures import ThreadPoolExecutor
def count(p):
 with p.open('rb') as f:
  ivf=f.read(4)==b'DKIF'
  if ivf:
   f.seek(32)
   n=0
   while (h:=f.read(12)):
    if len(h)!=12:break
    f.seek(int.from_bytes(h[:4],'little'),1)
    n+=1
  else:
   n=subprocess.run(['ffprobe','-v','quiet','-count_packets','-select_streams','v:0','-show_entries','stream=nb_read_packets','-of','csv=p=0',p],capture_output=True).stdout.strip().decode()
  print(p.name,n,flush=True)
with ThreadPoolExecutor(3) as pool:
 list(pool.map(count,[p for p in Path('v').iterdir() if not p.name.startswith('invalid')]))
