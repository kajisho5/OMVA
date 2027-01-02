"""Arguments: path to the release libomva.rlib of #267 and RFC 8251 vector directory."""
import subprocess,sys,tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as folder:
    exe=Path(folder)/'check'
    subprocess.run(['rustc','--edition=2021','-O','-C','overflow-checks=yes','--extern','omva='+sys.argv[1],
                    Path(__file__).with_name('check.rs'),'-o',exe],check=True)
    subprocess.run([exe,sys.argv[2]],check=True,timeout=180)
