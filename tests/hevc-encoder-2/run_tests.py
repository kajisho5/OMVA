import subprocess
subprocess.run(['cargo','test','--lib','hevc_encoder::'],check=True)
subprocess.run(['python3','tests/hevc_encoder/run_tests.py'],check=True)
