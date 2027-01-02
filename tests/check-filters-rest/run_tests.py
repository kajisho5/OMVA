"""Pass the release libomva.rlib built from #271."""
import subprocess,sys,tempfile
from pathlib import Path
with tempfile.TemporaryDirectory() as folder:
    exe=Path(folder)/'check'
    subprocess.run(['rustc','--edition=2021','-O','-C','overflow-checks=yes','--extern','omva='+sys.argv[1],
                    Path(__file__).with_name('check.rs'),'-o',exe],check=True)
    subprocess.run([exe],check=True,timeout=180)
