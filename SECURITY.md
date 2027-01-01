# Security

OMVA reads files that strangers have made. A file that makes it crash, hang,
use far more memory than its size explains, or write outside of the output it
was given is a security defect, even if nothing worse is known to follow
from it. So is a damaged or manipulated file whose result is reported as a
verified success.

## Reporting

Please report such a defect privately:
[Report a vulnerability](https://github.com/kajisho5/OMVA/security/advisories/new).
Don't open a public issue for it.

Say which component and which commit you ran, with which arguments, on which
system, and what happened. Attach the file if you may share it, or describe
how to make one like it. Everything that is not a security defect belongs in
the [issues](https://github.com/kajisho5/OMVA/issues).

OMVA is an early project without a team on call, so no time for an answer is
promised.

## Versions

There are no releases yet. Corrections are made on `main` only.

## What OMVA does about it

- **No foreign code.** OMVA uses the standard library of Rust and nothing
  else: no crates, no C. The compiler refuses `unsafe` in the whole
  repository (`unsafe_code = "forbid"` in `Cargo.toml`). So an access outside
  of a buffer stops the program instead of reading or changing other data
- **Numbers in a file are claims.** Calculations that overflow are errors in
  the released programs too (`overflow-checks = true`), and memory is not
  reserved by what a file merely says about itself
- **Failures are results.** Every failure is an error with a registered code
  ([registry](docs/error-taxonomy.md)), and leaves no output behind
- **No network.** No component opens a connection or starts another program.
  The [usage record](README.md#usage-recording-opt-in) is off by default and
  stays on your computer
- The functions on which the others depend are
  [proven with Kani](docs/contracts-and-proofs.md) as far as that is possible.
  Tests damage files at many places and expect an error or a right result,
  never a crash

## What it does not do

- It is no sandbox. A component can read and write what the user who starts it
  can. Whoever runs it for strangers should limit memory, time and the folders
  that it can reach
- If the system refuses memory or the stack is too small, the process ends
  without a structured error. The other known holes are in
  [Contracts and proofs, §5](docs/contracts-and-proofs.md#5-known-holes)
- Nobody outside of the project has examined the code
