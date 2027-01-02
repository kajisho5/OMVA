# WebVTT check of #272

Run python3 tests/check-subtitles-rest/run_tests.py /path/to/libomva.rlib with each release library. Linux only. No implementation files in this check.

* The seven malformed start times all exposed the same error in 506d421, where a general subtitle clock accepted them despite the [WebVTT timestamp syntax](https://www.w3.org/TR/webvtt1/#webvtt-timestamp). For example, 00:01.1 was interpreted as 1.1 seconds instead of failing the three-digit fraction requirement. The assertion failed before the correction. With d59d1d0 on the implementation continuation, all seven are rejected and the valid short form 00:00.001 remains readable.
* A handwritten CRLF file with two overlapping cues after an hour preserved identifiers, Japanese text, line breaks, inline markup, line, position and alignment. Tested UTF-8 with and without BOM and exact 90 kHz ticks.
* Rejected 2,048 distinct four-digit fractions. The expected cues distinguished six changes in whole seconds, milliseconds, percentage, markup, second line and alignment.
* No attempt to render cues or review other subtitle grammars in this pass. MCC remains unavailable.
