# OMVA share Component Specification v0.1 Draft

Created 2026-12-26. It divides one job among several agents that work at the same time, so that none of them gets in the way of another. This version divides the work of writing subtitles for one file. Reading and decoding are stated in movie-model-spec.md and audio-decode-spec.md, subtitle files in convert-spec.md §6.1. Error codes are those of the OMVA Error Taxonomy Registry 0.11.

Status: Draft. Reference implementation: `src/share.rs`, `src/job.rs`, `src/sections.rs`.

## 1. Role and Responsibility

- An agent is whoever runs the commands: an AI, a program or a person. share does not start agents and does not know how many there are. Each of them takes the next free section when it is ready, so a fast one does more, and one more can join at any time
- **share does not recognize speech.** It divides the sound, hands out the sections, collects the subtitles, and checks what can be checked without understanding the text. Whoever takes a section writes its subtitles with whatever recognizes or translates speech
- The result is one subtitle file with the times of the whole movie. `convert` adds it to the movie (convert-spec.md §6)
- What a job promises:
  1. **No work is lost and none is overwritten.** Every agent writes only files that belong to its own claim. Nothing in the folder of a job is ever changed or deleted (§4)
  2. **Two agents never get the same section**, except if the time of the first one is over, or if the second one asks for it (§5.2)
  3. **An agent that stops does not stop the job.** Its section is free again after a time that the job states
  4. **Nothing is missing without a word.** The sections cover the sound without a gap. `merge` refuses a job with a section that has no result, and states where there is sound but no subtitle

## 2. Interface

```
share plan    [--format json|xml|csv] <input> --job <folder> [--seconds <n>] [--lease <n>]
              [--track <n>] [--language <code>] [--notes <path>] [--threshold <dB>]
share take    [--format …] <folder> [--worker <name>] [--second]
share done    [--format …] <folder> --claim <claim> (--subtitles <path> | --no-speech)
share give-up [--format …] <folder> --claim <claim> --reason <text>
share reopen  [--format …] <folder> --section <n> --reason <text> [--discard-result]
share status  [--format …] <folder>
share merge   [--format …] <folder> --output <path> [--overwrite]
```

- `plan` makes the job. One agent does this, once
- `take`, `done` and `give-up` are for everyone who works on it. `status` changes nothing
- `reopen` and `merge` are for the one that is responsible for the result
- Each report states the commands that can come next, with their arguments, in the field `next`. An agent needs to know only `share take <folder>`
- An unknown or missing argument is a usage error: one line on stderr, exit code 2. A failure is one line of JSON on stderr, exit code 1. That no section is free is no failure, but a state (§5.2)

## 3. The Sections

`plan` reads an MP4, MOV, MP3 or WAV file. The sound of a track is what the movie plays of it, with its pauses (audio-decode-spec.md §5).

### 3.1 Where They Begin

- The number of sections is the length of the sound divided by `--seconds` (default 300, at least 1), rounded to the nearest integer, and at least 1. The places where they would meet are spread evenly
- Each of these places then moves to a pause nearby, because a word that is cut in two is lost for both sides. The sound is measured in blocks of 50 ms. Of all runs of 8 blocks (0.4 s) within a quarter of a section, but at most 30 s, the one with the least energy is chosen, and of several equal ones the nearest. The sections meet in the middle of the pause that has these blocks
- If the level of this run is above the threshold of §3.2, there is no pause. The sections then meet in the middle of the run. The report states `in_sound` for the section behind it, and `merge` lists the texts on both sides for a check
- The same input with the same options is always divided in the same way

### 3.2 What Counts as Sound

A block has sound if its level is above the threshold. If `--threshold` is not given, this is 25 dB below the mean level of all sound, but not below −60 dBFS. The level of a block is the mean of the squares of its samples in all channels.

### 3.3 What an Agent Gets

- For each section a WAV file with 16 bits, and the sample rate and channels of the input. It begins with the section, so the times of its subtitles count from 0
- `plan` writes the files of all sections at once. The folder then has all that the agents need. The input can be moved or deleted, and the folder can be copied to another computer before the work begins
- After writing, `plan` reads all files again. Together they have to contain every sample of the sound exactly once (§7)

## 4. The Folder of a Job

| Name | Content |
|---|---|
| `job.txt` | The sections, what counts as sound, and the settings. Written last: a folder without it is no job |
| `notes.txt` | A copy of the file of `--notes`: names, how to write them, what the subtitles are for. Every agent gets it with its section |
| `sounds/3.wav` | The sound of section 3 |
| `claims/3.2` | The second claim to section 3 |
| `given-up/3.2` | The one with this claim has given up, and why |
| `drafts/3.2.srt` | Where the one with this claim writes. Nobody else writes there |
| `results/3.0` | The result of section 3 |
| `reopened/3.2` | All claims to section 3 up to the second one are void, and why |

- **Every file is written under another name first and then gets its own name in one operation that fails if the name exists** (movie-model-spec.md §5.6). So of several agents that want the same name, exactly one gets it, and nobody reads a file that is not complete
- No file is changed or deleted after that, apart from drafts. There is no lock that someone could forget to release, and no list that two could change at the same time. What the state of a section is follows from the names of the files alone (§5.1)
- On a drive on which this is not one operation, for example with exFAT, `plan` fails before it writes any sound (io_error / write_failed). The folder then has to be on another drive
- `job.txt`, `notes.txt` and the results state a digest of their content. If it does not match, the answer is corrupt_file / invalid_job

## 5. The Work

### 5.1 The State of a Section

The claims of a section are numbered from 1. Let r be the highest number in `reopened`, or 0. Only claims above r count.

| State | When |
|---|---|
| `done` | `results/<section>.<r>` exists |
| `in_work` | Otherwise, if one of the claims has neither been given up nor is older than the lease |
| `set_aside` | Otherwise, if there are 3 claims or more |
| `free` | Otherwise |

A section that has failed three times would probably fail a fourth time, and would keep the agents from the others. It is therefore set aside until someone looks at it. `reopen` makes it free again.

### 5.2 take

- Gives the free section with the fewest claims, and of those the first one. A section that somebody has given up therefore comes behind the ones that nobody has tried
- Another agent can be faster between looking and claiming. Then take looks again. One of the two always succeeds, so this ends
- What take cannot read, such as damaged notes, is an error before the claim is made. So no section waits for an agent that got nothing
- The lease (`--lease`, default 900 s) counts from the time of the claim, by the clock of the drive on which the folder lies. Computers with different clocks can therefore work on one job
- `--second` gives a section that somebody else has, if none is free: the one with the fewest claims in work, and of those the oldest. The first result counts. This helps if the last agent is slow, and costs the work of one agent
- The report states `state`: `taken` with the claim, the sound file, the notes, the language, the time left and the path for the draft; `nothing_free` with the number of seconds after which a lease ends; `all_set_aside` if all sections without a result are set aside, so that nobody can go on until someone reopens one; or `finished` if every section is done. If no section was given, `claim` is `null`

The times that `status` states come from the same clock. If the folder cannot be written, they come from the clock of the computer.

### 5.3 done

- `--subtitles` is a SubRip or WebVTT file. Its times count from the beginning of the sound file. share adds the beginning of the section
- Refused, with the line: a file that cannot be read (convert-spec.md §6.1), and a subtitle that begins at the end of the section or behind it (invalid_argument / range_out_of_bounds). This is what happens if the times are those of the whole movie. An end behind the end of the section is moved to it, and the report counts them (`shortened`). It also counts the subtitles without a text or a duration, which are not taken over (`left_out`)
- `--no-speech` states that there is nothing to write. A file without subtitles is refused, because it can also mean that something went wrong
- The report lists `sound_without_subtitles`: where the section has sound for 1 s or longer, without a pause of 0.5 s, and no subtitle. This can be music or speech that was missed. share cannot tell the difference, the agent can. The times are those that the agent uses, from the beginning of the sound file (`times_count_from`)
- The first result of a section counts. If another one was there first, the report states `accepted: false`, and nothing has to be done. This is also the case if the section has been reopened since the claim. A result is accepted even if the lease has ended, as long as there is no other
- Running the same command again gives the same answer

### 5.4 give-up

States that this claim will not have a result, and why. The section is free for others at once, and they see the reason. A claim that is not given up ends with its lease.

### 5.5 reopen

For a section that is set aside, or whose result is not good enough. Whoever takes it next sees the reason. If there is a result, it takes `--discard-result`, so that nobody who has looked at an old report discards one that has come in the meantime. The former result stays in the folder, but does not count any more. The report names it (`discarded_result`).

## 6. merge

- Every section must be done. Otherwise: invalid_argument / job_not_finished. The message and `details` list the others, with their states and the last reasons
- The output is SubRip if its name ends in `.srt`, WebVTT if it ends in `.vtt`. Other names: unsupported_format / unsupported_output. SubRip has no way to state a text that looks like one of its tags, or one with a line of spaces only. Such a text is refused with the same code
- The report states how many subtitles there are, and who wrote how many sections. It lists the sections without speech, `sound_without_subtitles` for the whole movie, and the places where sections meet in sound (§3.1, `joints_in_sound`), with the last text in front and the first one behind. A look at these places is all that the division adds to the work. These times are those of the movie
- For a movie with pictures, `next` states the command of `convert` that adds the subtitles, with the language of the job

## 7. Exit Verification

| Command | Check |
|---|---|
| plan | `sound_files`, `samples`: the files that were written have as many samples as the sound |
| plan | `digest`: the samples of all files, one after the other, have the digest of the sound, which was decoded a second time for this |
| merge | `subtitles`: the output is read again and has the same texts, styles and times as the results |
| merge | `order`: each subtitle lies within its section, and no section begins before the one in front of it has ended |

## 8. How Much Faster It Is

- What cannot be divided is `plan` and `merge`. The rest takes as long as the agent with the most work. With as many agents as sections, that is the longest section. The report of `plan` states `speedup_at_most`: the length of the sound divided by that of the longest section
- Measured on 2026-12-26 on a computer with four processor cores, with 425 s of synthetic speech (100 sentences), sections of about 45 s, and a speech recognizer that uses one core and knows the words of these sentences. Each agent is a program that takes a section, recognizes the speech and hands in the subtitles until nothing is left:

| | Time | Beside the undivided file | Subtitles | Wrong words |
|---|---|---|---|---|
| One recognizer, the whole file | 10.1 s | 1 | 98 | 2.6 % |
| 1 agent, 9 sections | 11.0 s | 0.92 times as fast | 100 | 0.3 % |
| 2 agents | 6.1 s | 1.67 times | 100 | 0.3 % |
| 4 agents | 3.7 s | 2.75 times | 100 | 0.3 % |

- `plan` took 0.09 s and `merge` 0.003 s of this. No section began in sound, and nothing was missing at the places where the sections meet. The undivided file has more wrong words because the recognizer joined sentences there
- Three agents that are language models did the same with 154 s of other sentences, 7 sections and notes about names. They began within 0.2 s of each other, and the first two claims were 1.6 ms apart. They did 4, 2 and 1 sections in 30.4 s; one after the other, these sections would have taken 69 s. No section was done twice. 32 of 36 sentences were right. The recognizer had returned only a part of three others, or nothing. The agents left them out, as the notes told them to, and `sound_without_subtitles` states exactly these three places. One sentence had a wrong word, which share cannot notice
- This is a measurement of the division, not of how well speech is recognized. Real speech has shorter pauses and more noise

## 9. What Others Do

Programs that divide the recognition of one file exist: [whisper.cpp](https://github.com/ggml-org/whisper.cpp/blob/master/include/whisper.h) has a function for it, whose description warns of errors where the parts meet, and [transcription-agent-go](https://github.com/cyanxxy/transcription-agent-go) divides at pauses. There, one program starts the parts and waits for them. Tools in which several language models translate or correct subtitles or books, each with a file of its own and a list of terms that all of them get, exist as well ([video-subtitles](https://github.com/omerfarukdemiral/video-subtitles), [srt-skill](https://github.com/fredchu/srt-skill), [translate-book](https://github.com/deusyu/translate-book)). share takes these two ideas from their descriptions. What it adds: the agents do not have to know of each other or run on the same computer, one of them can stop at any time, and the result is checked against the sound.

## 10. Limits and Open Points

- Several agents on one computer are only as fast as its cores or its connection allow. share cannot know this
- share does not compare how names are written in different sections. The notes are the means for this
- Dividing the translation or correction of a subtitle file that exists already: not in this version
- An agent cannot extend its lease. If it needs longer, another one can get the section, and the first result counts
- Whether network drives give a name in one operation (§4) has not been tested
- Sound in AAC-LC or MP3, or a WAV file with integers. `share` refuses others with the codes of `decode`
- The sound files have the sample rate of the input. A recognizer that wants another one has to convert them

## Change History

- 0.1 (2026-12-26): First version
