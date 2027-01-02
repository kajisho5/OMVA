import subprocess
subprocess.run(['cargo','test','--lib','av1_encoder::'],check=True)
subprocess.run(['python3','tests/av1_encoder/run_tests.py'],check=True)
subprocess.run(['cargo','build','--release','--example','av1_encode','--example','av1_decode'],check=True)
subprocess.run(['python3','tests/av1-encoder-2/screen.py','target/release/examples/av1_encode',
                'target/release/examples/av1_decode'],check=True)
