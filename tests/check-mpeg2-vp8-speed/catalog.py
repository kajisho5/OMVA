import concurrent.futures,subprocess,re,urllib.parse
url='https://standards.iso.org/ittf/PubliclyAvailableStandards/ISO_IEC_13818-4_2004_Conformance_Testing/Video/bitstreams/'
def scan(d):
 s=subprocess.check_output(['curl','-fsSL','--retry','2',url+d]).decode()
 return [(urllib.parse.unquote(p),b) for p,b in re.findall('href="[^"]+/bitstreams/([^"]+)"><span>[^<]+</span></a></td>\\s*<td data-sort="[^"]+"><span>([^<]+)',s)]
with concurrent.futures.ThreadPoolExecutor(6) as pool:
 dirs=['']
 while dirs:
  batch=dirs
  dirs=[]
  for files in pool.map(scan,batch):
   assert files
   for f,b in files:
    if 'item' in b:dirs.append(f+'/')
    else:print(f,b,flush=True)
