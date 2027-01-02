import concurrent.futures,subprocess,re,urllib.parse
url='https://standards.iso.org/ittf/PubliclyAvailableStandards/ISO_IEC_13818-4_2004_Conformance_Testing/Video/bitstreams/'
from pathlib import Path
def get(f):
 if not re.fullmatch(r'[A-Za-z0-9_./-]+',f) or '..' in f or f.startswith('/'):raise ValueError(f)
 p=Path('iso-video')/f
 p.parent.mkdir(exist_ok=True,parents=True)
 if not p.exists():
  subprocess.run(['curl','-fsSL','--retry','2','--max-time','120',url+f,'-o',p],check=True)
 subprocess.run(['gzip','-t',p],check=True)
with concurrent.futures.ThreadPoolExecutor(5) as pool:
 names=[x.split()[0] for x in open('files') if x.split()[0].endswith('.gz') and not re.search(r'(?i)read|txt|doc|trace|rtf|log|decoded|plot',x)]
 print(len(names))
 list(pool.map(get,names))
