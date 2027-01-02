"""Fetch official media only. Use a fresh scratch directory."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import re
import subprocess
import urllib.request
from xml.etree import ElementTree

base='https://storage.googleapis.com/downloads.webmproject.org'
prefix='test_data/libvpx/'
extra={'invalid-crbug-1558.ivf','invalid-crbug-1562.ivf','invalid-crbug-629481.webm','invalid-crbug-667044.webm'}

def listing():
    marker=''
    while True:
        with urllib.request.urlopen(base+'?prefix='+prefix+marker,timeout=60) as r:
            page=ElementTree.fromstring(r.read())
        for row in page.findall('{*}Contents'):
            name=row.findtext('{*}Key').removeprefix(prefix)
            if ('vp9' in name.lower() or name in extra) and name.endswith(('.webm','.ivf','.mkv')):
                assert re.fullmatch(r'[A-Za-z0-9_.-]+',name)
                yield name,int(row.findtext('{*}Size'))
        if page.findtext('{*}IsTruncated')!='true':break
        marker='&marker='+page.findtext('{*}NextMarker')

def load(item):
    name,size=item
    p=Path('v')/name
    if not p.exists() or p.stat().st_size!=size:
        subprocess.run(['curl','-fsSL','--max-time','600','--retry','2',base+'/'+prefix+name,'-o',p],check=True)
    assert p.stat().st_size==size,p

Path('v').mkdir(exist_ok=True)
with ThreadPoolExecutor(5) as pool:
    print(len(list(pool.map(load,listing()))),'files')
