import subprocess
subprocess.run(['cargo','test','--lib','av1_encoder::'],check=True)
subprocess.run(['python3','tests/av1_encoder/run_tests.py'],check=True)
