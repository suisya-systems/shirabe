# Design: shirabe takes a job, looks it up, keeps it and says what became of it

This is the design of the program with its look-up. The question to the person (Issue 3) builds on it. Nothing here has met the real provider yet: what is said of it was read in its documents on 2026-12-31. Issue 8 tries it with a real key and measures.

## In short

- Rust, four direct dependencies: `serde`, `serde_json`, `toml`, `ureq`. No database, no async runtime.
- The look-up is a conversation with a model over the provider's Messages API. It may use web search and web fetch, both of which run at the provider, and nothing else.
- Before each request its highest cost is worked out and written down; only then is it sent.
- One folder, open to its owner alone, with one small file for each job. `forget` replaces that file by one without texts, so nothing has to be scrubbed out of a database.
- One resident service, `shirabe serve`, started by systemd (Linux) or launchd (macOS). The commands never start work; they only read and write the folder.

## Commands

The caller is one program of the same person on the same machine. It runs these commands; shirabe never calls it and opens no port.

| Command | stdin | What it does |
| --- | --- | --- |
| `shirabe who` | none | Prints the desk's name D, its folder F and its ceilings |
| `shirabe who --kind talk` | none | The same with the ceilings of [the talk](#the-talk), or why it is off |
| `shirabe ask --desk D --folder F --key K --minutes M --cost C --currency CUR --wait-hours W` | the request | Writes the job down with these limits. The same key with the same bytes and limits is the same job; with others it is refused |
| `shirabe ask --kind talk --desk D --folder F --key K --minutes M --cost C --currency CUR --characters N` | the question as JSON | The same for a question of the talk |
| `shirabe show --desk D --key K` | none | Prints the job. Changes nothing |
| `shirabe answer --desk D --folder F --key K --question Q` | the answer | Answers the question that waits (Issue 3; until then refused as `question`) |
| `shirabe cancel --desk D --key K` | none | Ends the job. An ended job stays as it ended. An unknown key is written down as cancelled |
| `shirabe forget --desk D --key K` | none | Ends the job if it runs, deletes its texts, keeps the key and the numbers. Also for an unknown key |
| `shirabe serve` | none | Runs the service |

- An answer: `{"interface": 1, "desk": D, "folder": F, "job": {...}}`; for `who`, `"most": {"minutes", "cost", "currency", "wait_hours"}` in place of `job`.
- `state` is one of `waiting`, `working`, `question`, `done`, `failed`, `cancelled`, `forgotten`, `none`; `reason` one of `time`, `cost`, `provider_limit`, `interrupted`, `no_answer`, `error`.
- A refusal: `{"interface": 1, "desk": D, "folder": F, "refused": R}`, R one of `limit`, `busy`, `key`, `question`, `desk`. This call took nothing.
- For the talk alone there are also the reasons `tool` and `month`, the refusal `off`, and in `job` the fields `kind` and `reply`. What is printed for a look-up has none of them.

## The interface, made exact

| Point | Form |
| --- | --- |
| `cost`, `most.cost` | A JSON string holding a decimal amount with 2 to 6 decimals: `"0.00"`, `"1.25"`, `"0.000001"`. Never negative. A string, because a JSON number can lose digits in a reader that uses floating point |
| `--cost` | Digits, then optionally a point and 1 to 6 decimals: `1`, `1.00`, `0.25`. Compared as an amount, so `1` and `1.00` are the same limit |
| `--minutes`, `--wait-hours` | Whole numbers from 1 |
| A well-formed number too large to hold | Above any ceiling: `limit` |
| `--currency`, `currency` | Three capital letters |
| `runner_seen_at` | Whole seconds since 1970 (UTC), or `null` when no service ever ran. It is the time the service was last alive, whatever job is shown |
| K | 32 lower-case hexadecimal digits (128 bits). D has the same form. Another form is a malformed call |
| Fields of `job` | Always there: `state`, `taken`, `answered` (`null` when no answer was taken), `worked_seconds`, `cost`, `cost_final`, `runner_seen_at`. Only where they apply: `question`, `page`, `reason` |
| Unknown key in `show` | `state` `none`, `taken` false, `answered` null, `worked_seconds` 0, `cost` `"0.00"`, `cost_final` false (nothing has ended; an `ask` may still come). Never given for a key whose file cannot be read: the command fails |
| `busy` | Another job of the same kind has not ended (`waiting`, `working` or `question`). A job that waits through a restart is that one job, so there is no queue |
| `--folder F` on `ask` and `answer` | F exactly as `who` printed it, compared byte for byte with the F this call would print. Another F is refused as `desk`, before stdin is read and before anything changes. Left out, the call is malformed |
| Order of the checks in `ask` | `desk` (D, then F), then `limit`, both before stdin is read. Then under the lock: D and F again; a known key gives its job (same bytes and limits) or `key`; then the ceilings again; then `busy`; then the job is written |
| Order in `answer` | `desk` (D, then F) before stdin; then stdin; then `question` |
| Text on stdin | UTF-8. Anything else is a malformed call, since an answer in JSON could not give it back |
| `desk` in a refusal | The name of the desk that answers, not the D it was given. If the folder was replaced by another desk's while `ask` read its request, it is the one that is there now |
| Exit code | 0 when a JSON object was printed, a refusal included. 1 when the command failed. 2 when the call itself is malformed. With 1 and 2 stdout is empty and stderr says why. A caller can go by the JSON alone |

What follows from these:

- The ceilings are read again under the lock, because the service may have started with others while the caller was still sending the request. A job is never written above the ceilings then in force, nor while a faulty setting stops the service.
- A failed `ask` (exit 1) is ambiguous. `refused` is printed only on paths that took nothing.
- An `ask` for a known key that is called after a ceiling was lowered below its limits is refused as `limit`; `show` still tells what became of the job. If the ceiling falls, or a setting becomes faulty, only while the text is still being sent, the known key gives its job, since nothing new is written. A job once taken keeps its own limits.
- The same `ask` for a job that was taken and then cancelled gives that job, `cancelled`. After `forget`, or for a key closed before any job came, every `ask` is refused as `key`.
- A desk moved between `who` and `ask` has the same D and another F. That is why `ask` and `answer`, which carry a text, also carry F. `show`, `cancel` and `forget` carry D alone: they send no text, and a moved desk must still be reachable.
- K, requests, pages and answers never appear on stderr or in a log. A malformed call is described without repeating its values, and a file of the record that cannot be read is described without its key or content.

## Language and crates

Rust: one program file for both systems with no runtime beside it; file locks (`File::lock`), file modes, atomic rename and full sync to disk are in the standard library; states and refusals are closed lists that the compiler checks.

| Crate | Why |
| --- | --- |
| `serde` (derive), `serde_json` | Answers on stdout and the files of the record |
| `toml` (only `parse`, `std`) | The settings file. Its `DeTable` keeps a number as it was written, so an amount never passes through floating point |
| `ureq` (only `rustls`) | HTTPS. It blocks like the rest of the program, and `Agent::shutdown()` ends a read from another thread. With it come `rustls`, `webpki-roots` (the certificate authorities, as of its release) and `aws-lc-sys`, which needs a C compiler to build |
| `tempfile` (tests only) | A throwaway home folder for each test |

Not taken:

- The provider's SDK for Rust: beta, async only, needs a newer Rust than 1.89, takes an address from the environment, and tries again by itself, which one reservation would not cover.
- `rusqlite`: texts would stay in free pages and the write-ahead log unless scrubbed.
- `clap`: a few commands whose options are all required, once each.
- Crates for time, random numbers or `libc`: whole seconds, `/dev/urandom` and the standard library do. A few C functions are declared by hand, in `src/lib.rs` and `src/bounds.rs`.
- `landlock`, `seccompiler`: each brings more crates for about 100 lines.

## Where things are

| | Linux | macOS |
| --- | --- | --- |
| Folder F | `<home>/.local/share/shirabe` | `<home>/Library/Application Support/shirabe` |
| Settings | `<home>/.config/shirabe/settings.toml` | the same |
| Settings of the talk | `<home>/.config/shirabe/talk.toml` | the same |

- Both are found from `HOME` alone. The `XDG_*` variables are ignored on purpose: a service manager and a caller often have different ones, and the two sides would then use two folders.
- The settings are outside F, because F is to hold nothing of the person's besides the key and the record.
- F is printed with links followed. A path that is not UTF-8 cannot be printed exactly, so there every command and the service stop.
- The service makes F and `jobs/` with mode 0700 and its files with 0600. If F or `jobs/` is itself a link, is no folder, or is open to group or others, the service and every command stop and say so; nothing is repaired silently.
- Moved to another machine or home, the folder keeps D and prints another F.
- The commands never make F. Before the first start of the service they fail and say that.

What is in F:

| File | Holds | Written by |
| --- | --- | --- |
| `record.json` | D; the ceilings in force, or the faults of the settings that stopped the last start; the key of the newest job; for the talk the same two, `talk` and `newest_talk` | service at start; `ask` (newest key) |
| `jobs/<K>.json` | One job: its limits, request, state, page, reason and numbers, and what is reserved for a request under way. For a talk question also `kind`, `month`, `month_currency`, and `reply` in place of the page | `ask`, `cancel`, `forget`, service |
| `alive.json` | When the service was last alive | service, at a good start after `record.json`, and every 30 s |
| `lock` | Nothing; held for each change | all but `show` and `who` |
| `serving` | Nothing; held by the service as long as it runs | service |
| `new`, `jobs/new` | The next content of one file, renamed into place within its own directory | whoever holds `lock` |
| `key` | The provider's key; read when a job begins | the person |

- **Each change** is made under `lock`: write `new` in the directory of the file it replaces, sync it, rename, sync that directory; only then does the command answer. A reader sees the old file or the new one, never a half. A command that is killed loses the lock with the process. Whoever takes the lock first looks again whether F and `jobs/` are still folders of their owner alone, then removes any `new` left behind in either place, so no text stays there. A command that finds the job already as it should be syncs `jobs/` before it answers, since the one that wrote it may have been killed before its sync.
- **`ask` writes the newest key first, then the job.** Killed in between, the pointer names a job that does not exist, which counts as no job. The other order could leave an accepted job that the service never sees. A job file that exists but cannot be read is not that case: `ask` then fails.
- **stdin is read before the lock is taken**, so a slow caller holds nobody up.
- **Nothing lost is made anew.** `jobs/` is made only at the first start, before `record.json`. If `record.json` is there without `jobs/`, or is missing while `alive.json` or any file in `jobs/` is there, the service stops. It never invents a second D for a desk that has served, and never opens a used key again.
- A record or job file that is not a plain file, a link included, counts as unreadable. So does a `record.json` without its newest key (`null` when there is none), or in which D or that key has another form.

## The life of a job

| From | By | To |
| --- | --- | --- |
| no file | `ask` | `waiting`, `taken` true |
| no file | `cancel` / `forget` | `cancelled` / `forgotten`, `taken` false, cost 0, `cost_final` true |
| `waiting` | service | `working` |
| `waiting` | `cancel` / `forget` | `cancelled` / `forgotten`, `cost_final` true |
| `working` | service, when the look-up returns | `done` with `page`, or `failed` with `reason`; `cost_final` true |
| `working` | service, when time or cost is used up | `failed`, `time` or `cost`; `cost_final` **false** until the look-up has stopped |
| `working` | `cancel` / `forget` | `cancelled` / `forgotten`, `cost_final` **false** until the service has stopped the work and written the last numbers |
| `working` | service, when it has no look-up for it (at its start, or once a damaged file was mended) | `failed`, `interrupted`, `cost_final` true |
| any ended state | `forget` | `forgotten`; numbers kept, `cost_final` as it was |
| any ended state | `cancel`; `forget` of a forgotten one | no change |

- The service reads the job again under the lock before each write. If a `cancel` or `forget` came first, it writes numbers alone, so a page that arrives late is dropped and an erased text cannot come back.
- `forget` writes a file with the key, the state `forgotten`, `taken`, `answered`, `worked_seconds`, `cost` and `cost_final`, and what is reserved while the look-up still runs. Limits, request, question, answer, page and reason go.
- `cost_final` cannot stay false for good: each start of the service looks through all jobs once and settles any that ended while no service ran. A start that a faulty setting stops does this too, so that no job says `working` until somebody mends the settings. A `waiting` job waits on.
- With each sign of life the service looks through the whole record again, as at its start, but for the jobs at work, at most one of each kind. So a job whose damaged file was mended is settled within 30 s without a new start, and a record or `jobs/` that is lost, damaged or at odds with a waiting job stops the service within that time, also in the middle of a look-up.
- The newest key says which job may begin, but it is not trusted alone, since an older copy of `record.json` may have been put back. `ask` looks through all jobs and is `busy` if any of its kind has not ended. A waiting job that is not the newest of its kind stops the service (exit 78) until the person has forgotten it: whether it has worked before, nobody can say.
- No file of a job is ever removed, so no key is ever free again. This is one small file for each job ever asked.
- A job file that cannot be read does not stop the service: such files are counted on stderr and left alone. A command that needs one fails. If it is the newest job, every new `ask` fails until the person has mended it, since nobody can say whether that job has ended. The README says how to mend one, and that deleting it frees its key.

What `forget` does not cover: what was sent to the provider, freed blocks of the disk, swap, a backup of the whole machine, and copies or second names of a file that somebody made. shirabe makes no backup; the README says how to leave the folder out of the machine's.

## The service

- `shirabe serve` makes the folder if there is none, then takes `serving`, or stops if another service holds it. Only then does it write, so a second one cannot change the values in force.
- It reads the settings, settles what the last run left, writes the ceilings or the faults into `record.json`, and looks for a waiting job twice a second.
- The look-up runs on a thread of its own. Meanwhile the service writes `alive.json` and the job's `worked_seconds` every 30 s, and `cost` whenever the look-up reports a new one. Time in which the machine sleeps is not worked time.
- It ends a job as `failed`: `time` when its minutes are used up, `cost` when its cost has passed its limit, also when a page came with that cost. The wait for an answer is only stored; it has no effect before Issue 3.
- A look-up that has returned is judged by the moment it returned, taken in its own thread, and not by the moment the service gets the lock. Once it has the lock the service looks for news again before it judges, so a page that came in time counts however long the wait was.
- The look-up is a trait: it gets the request with its limits, a way to reserve and report cost, and a stop signal it can wait on at any time or hang a hook on. It returns a page or a reason.
- The service raises the stop signal on `cancel`, `forget`, used-up time and used-up cost, and starts no other job until the look-up has ended. If it has not ended 60 s later, the service aborts, and the next start settles the job. So a look-up that hangs cannot keep `cost_final` false or overlap the next job. The 60 s are fixed in the code.
- A waiting job whose currency is no longer that of the settings is not begun, since the prices are in the new one: `failed`, `error`, cost 0.
- The stand-in is a second program, `shirabe-stand-in`, which runs the same service code with a look-up steered by files in `<home>/stand-in/`, outside F, or with the real look-up against answers from files or a listener on 127.0.0.1. The shipped program thus has no hidden switch for tests. The README's install line names `--bin shirabe` alone.

How the service ends, and whether it is started again:

| End | How | Started again |
| --- | --- | --- |
| A faulty setting; a folder that is a link or open to others; a record or `jobs/` lost or unreadable; anything else in F that permissions keep the service from, but for the file of a single job, which is left alone and counted like a damaged one, and the key, without which only the look-ups fail; a waiting job that the record does not name | exit 78 | no: the person mends it first |
| Another service runs | exit 1 | systemd tries again; launchd does not |
| A look-up that does not stop, a panic, any other error (a full disk) | abort (SIGABRT) | yes, by both |
| SIGKILL | | systemd yes; launchd not before the next login or a start by hand, since it counts only crash signals |

- `service/shirabe.service`: a systemd user unit with `Restart=on-failure`, `RestartSec=10`, `RestartPreventExitStatus=78` and `LimitCORE=0`. `loginctl enable-linger` is needed for a start before the person logs in.
- `service/shirabe.plist`: a LaunchAgent with `RunAtLoad`, `KeepAlive` with `Crashed`, core size 0, and stderr in a log under `<home>/Library/Logs`. It starts at login, not before. launchd starts it again at once, but by its default not more often than once in 10 s. The release build aborts on a panic.
- **No memory dump**, since it would keep a request's text outside F, where `forget` cannot reach it. Before they read anything both programs set their core size to 0 (`setrlimit`) and on Linux also `prctl(PR_SET_DUMPABLE, 0)`, which holds where dumps are piped to a program and the core size does not. If either fails they go no further. The crash report macOS writes holds call stacks and registers, not the program's memory.

## The look-up

### The conversation

Each request holds the model, `answer_tokens` as `max_tokens`, one fixed `system` text, the messages so far and two tools: `web_search_20250305` with `request_searches` as `max_uses`, and `web_fetch_20250910` with `request_fetches`, `page_tokens` and citations. Later versions of the tools by default let the model write code that runs at the provider, so they are not used. No fallback model is named, since it would have other prices.

What follows an answer; the first row that fits holds. "Text" is the text after the last use of a tool, and not only spaces.

| Answer | Next |
| --- | --- |
| Usage incomplete | Text after `end_turn` or `max_tokens` is the page, else `failed`, `error`. The conversation does not go on, since its size is not known |
| `end_turn`, and a call was refused as `max_uses_exceeded` | The model wanted more. Its text, if any, is kept, and a user message lets it search on |
| `end_turn` or `max_tokens` with text | The page. After `max_tokens` it says that it was cut |
| `end_turn` or `max_tokens` without text | A write-up |
| `pause_turn` | The answer is sent back as it came, and the turn goes on |
| Anything else, `refusal` included | `failed`, `error` |

- **A write-up** is one request with the message "write the page now", `tool_choice` `none` and effort `low`, so that thinking is less likely to use up `max_tokens`. One without text ends the job as `failed`, `error`.
- **Before each user message that is added**, "search on" and "write the page now" alike, calls without a result, calls that were cut off, results without a call, blank texts and the thinking that then no longer stands where it was thought are left out of the answers since the last user message: the provider refuses a user message after an open call.
- **Winding down.** Before each request but the first: once cost or time has reached `wind_down_percent` of the job's limit, or a request that searches no longer fits into the cost, nothing more is searched. This is asked before a write-up too. A kept text is then the page; else a write-up is sent if it fits; else `failed`, `cost`. The page says that it was written early. Time is looked at again under the lock and just before sending. A request already under way runs on.
- But for what is left out like this, earlier messages never change, nor do the `system` text and the tools, since the provider checks thinking blocks against them. The one cache marker moves to the last user message.
- No request is tried again.

### The page

- The text, with the numbers of the sources after each part that cites them, then the notes, then `Sources:` with number, title and address. A page without a citation says that no source is cited.
- A citation of a fetched page holds only the number of the document, which is matched with the fetched pages in the conversation, in order. A source without a known `http` or `https` address is listed as "address not known".
- At most 3000 characters with all that. A longer page loses its end and the sources cited only there, and says so. The sources take at most 1500 characters; no text stays that has lost all of its sources. An address of more than 500 characters is given as its site.

### The key

- One line of visible ASCII in the plain file `key`, open to its owner alone. Else no request is sent, the job ends `failed`, `error`, cost 0, and stderr says why, as it does at the start.
- It goes into the header `x-api-key` and nowhere else; its type can neither be printed nor written as JSON.
- The address is a constant. No setting, argument, variable or file changes it; proxies from the environment and redirects are off, and only HTTPS is spoken. Only the stand-in can take another address, a port of 127.0.0.1, and it opens no key file.
- stderr gets the HTTP status and the name of the provider's error if it is one of those in its documents, never another name and never its message.

### Reserving and counting

`cost` is what is settled. `reserved` stands in the job's file alone and in no answer.

| | When |
| --- | --- |
| Made | Before each request, by the service under the lock, if `cost` and it fit into the limit. The look-up sends only once it is on disk |
| Given back | The time for sending passed in between |
| Replaced by the cost | An answer came whole. An HTTP 4xx costs nothing, nor does a request of which no byte of the body was sent |
| Added to `cost` | The look-up returned without settling it, or the service was started again: the request was cut off by `cancel`, `forget`, time, an error or the end of the service, and nobody knows what it cost. This is one write with `cost_final` |

- `cost_final` is true only when no request is under way and nothing is reserved.
- With T = `request_searches` + `request_fetches`, P = `page_tokens`, A = `answer_tokens`, C = tokens of the conversation and n = T + 2, a request that searches reserves n × C + A × (1 + ... + (n − 1)) + P × (1 + ... + T + T) tokens at the dearest of the three input prices, n × A at the price of output, and `request_searches` searches. The model is asked again after each result and reads all that was there before; one more time is for a refused call. A write-up reserves C and A once.
- C is the bytes of the first request. After an answer it is the larger of all tokens in its usage, and C before it + what was written + P for each result; to this come the bytes of each message added.
- **This is an estimate, not a ceiling.** The size of search results is not documented, `page_tokens` does not hold for a PDF, and more calls may be refused than one. The spend limit of the workspace is the outer bound.
- Usage is complete with all three input figures, the output figure of a `message_delta`, and, if there was a search, their number in a `message_delta`: the one at the start of the answer is from before any search. A missing figure is never taken for 0: the answer then counts with its reservation.
- All sums are whole numbers, rounded up once for each request. One that cannot be held is above every limit.

### How a request ends

- Each job has a connection pool of its own. The stop signal closes it, which ends the read under way. The end of the job's time is also the deadline of the request itself, so it holds while the service waits for the lock. Finding the name and connecting take at most 10 s each.
- `provider_limit`: HTTP 400 whose message begins `You have reached your specified` and holds `usage limits`, or HTTP 429 with the code `enforced_spend_limit_reached`. Any other error is `error`.
- An answer that breaks off counts with its reservation, whatever figures it gave before.

## The talk

A second kind of job: a short question with what was said before it, which gets a short answer in parts. It has a place, ceilings, a model and an amount for the month of its own, so it runs beside a look-up. What the provider answers is read in [a process of its own](#the-helper). All else said above holds for it too, but for what follows.

### In and out

- On stdin: `{"question": "...", "summary": "...", "exchanges": [{"asked": "...", "answered": "..."}], "decisions": ["..."]}`. Only `question` is required; at most five exchanges and three decisions. An unknown field, a blank text or any other form is a malformed call.
- `--characters` is the limit for all characters handed in, and again for those of the answer. There is no `--wait-hours`, since a talk question never asks back.
- The order of the checks: `desk`; exit 1 if the service is stopped by its settings; `off`; `limit`; then stdin and its form; `limit` for what was handed in; then under the lock as for a look-up. A key belongs to one kind: under the other it is refused as `key`.
- `reply` is `{"parts": [...], "met": [...]}`. A part is `cited` with its `sources`, or `explained`, by the provider's citations alone and never by what the text says. A source is `{"web": {"title", "address"}}` or `{"handed": "summary" | "asked" | "answered" | "decision", "number"}`. A citation that leads to neither counts as none. An address of more than 500 characters is given as scheme and host with `"cut": true`.
- `met` lists the limits that were met or passed: `cost`, `month`, `time`, `characters`, `tokens`. It is empty when none was.

### The conversation

- `src/talk.rs` holds both halves of it: what the helper does with an answer, and how the service writes a request and reckons its cost.
- The fixed `system` text and the question are the only orders. Everything else handed over is a `search_result` block with citations on and a `source` made here, such as `handed:decision:2`.
- The list of tools is one constant: `web_search_20250305`, with `searches` as `max_uses`. The provider counts that over a turn, so a question stays one turn.

What follows an answer; the first row that fits holds:

| Answer | Next |
| --- | --- |
| Any block but text, thinking, a `server_tool_use` named `web_search`, or its result | `failed`, `tool`. Nothing is run and no request follows |
| `end_turn` or `max_tokens` with text after the last search | The reply |
| It was a write-up | `failed`, `error` |
| Usage incomplete | `failed`, `error` |
| `end_turn` or `max_tokens` without text | A write-up, if it fits |
| `pause_turn` | The turn goes on, if the time is not wound down and the estimate fits; else a write-up, if that fits |
| Anything else, `refusal` included | `failed`, `error` |

What does not fit ends the question as `failed` with the first of `time`, `cost`, `month` that holds.

### The helper

What a web page or the model can choose the content of is taken apart in a process that can do nothing but talk to the service. `src/bounds.rs` has its limits and the tries, `src/bounded.rs` the line between the two.

| Bytes | Read in |
| --- | --- |
| TLS and HTTP: handshake, status, headers | the service, with the code of the look-up |
| The body: events, JSON, the model's text, citations, errors | the helper alone |
| What the model said so far, when a second request is needed | the service, which only checks its form and builds nothing from it |
| The finished reply | the service, checked as below |

- **Start.** For each question the service starts its own program with the internal command `talk-bound <its process number>`: empty environment, folder `/`, stdin one end of a socket pair, stdout and stderr `/dev/null`. Only the helper of the check below, which gets no question, has the service listen to its stderr. At its own start the service marks all descriptors above 2 as closed on exec and takes none above 1023; the helper's first act is to close 3 to 1023. A thread of its own starts, watches, kills and reaps the helper, so a start or an end that hangs holds no question up for more than its time and 3 s.
- **Both systems.** No memory dumps, 60 s of processor time, 2 GiB of memory. Measured on macOS, x86_64, with 64 MiB of an answer: up to 720 MiB for what a real one may look like, 60 MiB of paused results before it included, and up to 1844 MiB for the worst that the provider's form allows. An answer that is not of that form could take several GiB. The limit is no setting.
- **The helper's end.** The thread asks every 20 ms whether the helper has ended. Once it has, or had to be killed for its memory, the thread first keeps how, and then breaks off the request or the answer under way: nobody waits for the provider without a helper. One that is killed and still there 1 s later has its line cut, so nobody waits for it either. Only finding the host and connecting cannot be broken off; they take at most 10 s each. The question ends as `failed`, `error`, and the log says how the helper ended, unless the question was cancelled or its time was up. Nothing that a helper said before it was killed for its memory is taken any more, but for what an answer used. Once a request has its reservation the service asks the thread again: if that knows by then that the helper has ended, nothing is sent and nothing counts. A helper that ends later, or so shortly before that the thread has not seen it yet, can still have its request sent, and that counts with its reservation. The costs go by the rule below.
- **Linux, x86_64 alone.** The helper first limits its own addresses to 2 GiB (`RLIMIT_AS`); all memory that it can get has one. The kernel refuses it more, and the program then ends itself by a signal. The service cannot tell that from another fault, so the log names the signal and the limit. The helper asks the kernel to be killed with its parent and ends if its parent is not the process that was named. Then `no_new_privs`, Landlock with every right denied and no path or port allowed, and a filter that allows 25 system calls and answers EPERM to all others. Landlock does not cover a file's mode, owner or times, hence the list of what is allowed. A newer system library may need a call that is not on it: then the talk is off until the list is mended.
- **macOS.** `/usr/bin/sandbox-exec` with the profile in `src/bounds.rs`, which holds from the program's first instruction on. It denies all but the program file, the system's libraries, the names in the root folder and the size of a page of memory. `(deny default)` does not cover `process-info*`, so that is denied by itself: without it the helper could read the arguments and the environment of every other program. Facts about the machine stay open, such as its disks and serial number. The helper may become its own program again, in the same limits. macOS offers no limit to memory that fits, so the thread that watches the helper looks at its memory too (`proc_pid_rusage`), every 20 ms, and kills it above 2 GiB, or when a look fails while it lives. No helper gets a question before one look at it worked.
- **The tries.** Before it gets a question the helper tries the forbidden acts and tells how each ended: files in the home, the temporary folder and F; the key; a program; signals to, and facts about, other processes; a Unix socket, TCP, UDP, a port and, on Linux, a host's name and 2 GiB of memory at once (`reserve`). Only EPERM and EACCES count as refused, and for `reserve` ENOMEM alone. For a host's name any failure does, since the sockets it needs are tried too, and a key that is not there is no fault. A helper that dies at a try was not refused it. The service makes a file for this, named `talk-check-` and a random part, and takes only that one away again.
- **A host's name on macOS.** `getaddrinfo` opens the system's own log (`os_log_create`), which asks for the number of its process. `(deny process-info*)` refuses that, and the library then ends the process, before any name is asked for. So the service does not try it there: each try would leave a crash report. That no name can be looked up rests on what is tried and refused: the socket of `mDNSResponder`, a connection and a message. A death says less than a refusal, so `tests/talk_bounds.rs` alone tries the name, in a helper of its own, and takes only a signal after the first word as an end of it. Nothing else of the helper may open that log: it looks up no host, and uses no time zone, no locale and no notification of the system. Whatever should open it all the same ends the question as `failed`, `error`, with what was reserved.
- **At the start of the service** a made-up question then runs through the helper to its reply. Nothing is sent and nothing counted. This comes before the lock and the record, has 10 s, and is left out where a setting is at fault. If it fails, the talk is off: `who --kind talk` gives `{"off": [{"setting": "bounds", "kind": "not_held", "why": "..."}]}`, and the log says the same. `why` names how far the helper came, its exit status or signal if it ended by itself, and the first line of its stderr, cut to 200 characters of visible ASCII; that line can be the system's, such as one of `sandbox-exec`. If it happens first at a question, that one ends as `failed`, `error`, and the log says the same without that line.

What goes over the line: the helper asks for a request, for the next bytes of its answer, settles it by the usage that it read, and ends with a reply or a reason. The service decides what may follow what:

- The first request brings nothing of the model. Going on brings the newest answer alone, which the service puts after those it kept. If that cannot be sent back it brings nothing: the question then fails, or once the time has wound down a write-up follows. A write-up brings the whole turn, comes once and last, and offers no tool.
- An answer of the model must be a list of blocks of the allowed types, a call one of `web_search`, and neither field there twice. It goes into the request as it is; the service writes all else.
- The service reckons the estimate. From one request to the next the size of the conversation never falls.
- Nothing is settled before bytes were read, nor after an answer broke off. What is not settled counts with its reservation.
- The reply must be within its characters, cite just where it has sources, name only texts that this question handed over, and have addresses and titles by the rules of the page.
- The log gets no text of the helper: it names a sentence, an error or a stop reason, and the service looks that up in its own lists.
- Anything else ends the question as `failed`, `error`, and the helper is killed.

Most sizes: an answer of the provider 64 MiB, all paused answers of a question together 64 MiB, the reply 64 MiB and 256 MiB once it is read.

**Known limits.**

- What the newest answer said and used is the helper's word. One that was taken over can write a false reply, or report too little and so send more requests than the amounts allow.
- On macOS the helper can hold more than its limit between two looks. Measured on x86_64 with a limit of 512 MiB and a process that took memory as fast as it could: up to 793 MiB when it was killed. On a machine under load a look can come later, and then it is more. What is given back before the next look is not seen. A helper in which somebody else's code runs could hide memory from the look, and so use up that of the machine until its question ends; the system may then end other programs, the service among them.
- On macOS a helper that was taken over could sleep on after the service was killed by force, without a line to anything, with at most 60 s of processor time and with the memory that it holds: nobody looks any more. The helper as it is written ends when its line does.
- Look-ups have no helper.

### Its cost

- The estimate is the look-up's without fetches. The size of the first request is `fixed_tokens` and `tokens_per_character` for each character of the texts and their labels; bytes, as in the look-up, would be too much for Japanese. An estimate must fit into what is left of the question's cost and of the month.
- **A limit on starting, not a ceiling.** An answer that has passed the cost is handed on and says so in `met`, while a look-up fails.
- What the month has used is stored nowhere. Under the lock, before each reservation and at the end, the service adds up the files of all other talk questions with the same month and currency, and the question at work from memory. So `forget` and a restart change nothing in it, and a damaged file counts again once it is mended.
- The log gets one line for each request: estimate, cost, the four counts of tokens, searches, and why it stopped, in one of the program's own words. Without a whole answer the line has the estimate alone; what is counted then is in the job's `cost`.

### Beside a look-up

- One loop serves two places. With both at work each waits half as long for news.
- A newest key counts only for a job of its own kind. An `ask` that was cut off can leave a key in `newest_talk` that a look-up takes later, and the other way round.
- **Known limit:** a look-up that ignores its stop for 60 s ends the service, and the talk beside it ends as `interrupted`. A helper of the talk that hangs does not do that to a look-up: it is killed, and the question waits at most 3 s for its end.

## The settings

- The talk has a file of its own, so that no fault in it, not even broken TOML, reaches the look-ups. Its 17 settings go by the rules below, but a fault turns the talk off and stops nothing: the record and the log name it. The file is opened without waiting and must be a plain one, so a pipe there cannot hold up the start. Above 64 KiB it counts as unreadable.
- A bare number or string in TOML: `most_minutes = 60`, `most_cost = 5.00`, `currency = "USD"`, `prices.input = 4.00`. No value and no default stands in the code; the first values stand in the README alone.
- The ceilings are `most_minutes`, `most_cost`, `most_wait_hours` and `currency`; they alone are in the record. The look-up has `wind_down_percent` (1 to 99), `model`, the five `prices`, `request_searches`, `request_fetches`, `page_tokens` and `answer_tokens`. The prices are in `currency`: four for 1,000,000 tokens, `prices.search` for 1,000 searches.
- The service writes the values it started with into the record, and the commands go by those. A change takes effect when the service is started again.
- Each fault is named with its setting and kind: unset, unreadable, zero, negative. All faults are named, not only the first.
- With the file missing, all are unset. With a file that is not TOML or cannot be opened, all are unreadable, with the line of the error where there is one. If `prices` is no table, its five are unreadable.
- A number in another form is unreadable: a quoted one, a fraction for a whole number, more than 6 decimals, an exponent, one too large to hold, 100 or more for `wind_down_percent`. For `currency`, anything but three capital letters is unreadable, and for `model` anything but letters, digits, `-`, `.` and `_`; zero and negative apply to the numbers.
- An unknown name is reported on stderr and does not stop the service.
- After a start with a fault, `who` and `ask` fail and name the settings (a wrong D or F is still refused as `desk`). `show`, `answer`, `cancel` and `forget` go on working, so a caller can still learn what became of a job.

## Tests

But for those in `src/`, the tests use nothing of the library. The one in `src/connection.rs` puts faults in the place of the network and shows from which byte on a request counts as sent. Those in `src/bounded.rs` and `src/talk.rs` play the helper over a socket pair and show what the service takes from it, each most size included. The others take the paths of `shirabe` and `shirabe-stand-in` from Cargo's variables and run them as a caller would. Those in `tests/connection.rs` and one in `tests/talk_bounds.rs` need a port, on 127.0.0.1, and one in `tests/edges.rs` tries to connect there. None sends anything to the provider. None is skipped on either system but the cases named below as Linux only.

| Test | What it shows |
| --- | --- |
| All of these | First, in every case: both programs are there |
| `tests/commands.rs` | Two `ask` calls with one key: the test itself holds `lock`, gives both their request, sees that neither answers, and lets go; both answers show one job, and one job file with the right bytes is there. With different bytes: one job, one `key`. The same without the held lock, many rounds. A service started with lower ceilings, or with a faulty setting, while an `ask` still sends its request: no job is written; for a known key its job comes back. Other bytes or another limit: `key`. Another D, each command: the folder is the same byte for byte. The folder moved to another home after `who`: `ask` and `answer` with the old F are refused as `desk` while stdin is still open, and nothing changes; `show`, `cancel` and `forget` still work there. `desk` and `limit` are refused while stdin is still open. `busy`. A pointer to a job never written is no job; an unreadable newest job makes `ask` fail, and is mended as the README says. `cancel` and `forget` of an unknown key refuse a later `ask` with `taken` false, cost 0, `cost_final`. A malformed call, text that is not UTF-8 included: exit 2, empty stdout, a usage line on stderr, no value repeated. F or `jobs/` open to others or a link: the commands stop. A home that is not UTF-8 (Linux only): they stop |
| `tests/settings.rs` | Each ceiling at two values, a job just within and one just above, same program. A changed file counts after the restart and not before. Each fault of each setting stops the service (exit 78) and is named by the service, `who` and `ask` |
| `tests/service.rs` | The service killed at work: `failed`, `interrupted`, and the look-up was called once; the same when the next start has a faulty setting. A waiting job starts after a restart. A second service stops and changes nothing. A sign of life is written again. `cancel` at work: `cost_final` false, then true. Cost above the limit: `failed`, `cost`. Time used up while the look-up reports nothing: `failed`, `time`, a late page is dropped, `cost_final` becomes true. A look-up that ignores the stop: the service ends by SIGABRT, and the next start settles the job. A damaged `working` job, mended while the service runs, is settled. A lost record, with jobs and without, and a lost `jobs/`: exit 78, and nothing is made anew. The running service cannot be dumped (Linux only: its `/proc/<pid>/environ` is closed to its owner, while that of another process of the test is open). The two service files hold the restart rules and the core size |
| `tests/erasure.rs` | `forget` of a job that waits, works, is done: request and page are in no file of the folder, also after the service has settled the job and after a restart; a `new` left by a killed command is gone too. The numbers are still there |
| `tests/recovery.rs` | A record without its newest key, or with one of another form: the service stops (exit 78), `ask` fails and nothing outside `jobs/` is touched. A record that names no job, or another one, while a job waits: `ask` is `busy` and the service stops until that job is forgotten, also when that comes about while it runs. A record lost or damaged in the middle of a look-up stops it too. A repeated `ask`, `cancel` or `forget` fails if `jobs/` cannot be synced. A job that the record no longer names once the service has the lock is not begun. `jobs/` closed to reading, at a start or while the service runs: exit 78. `jobs/` replaced by a link, or gone, while the service runs: it stops, and nothing behind the link changes. A cancelled job whose numbers were not the last ones, damaged and mended while the service runs, is settled, also when another job is the newest by then. The README's commands for a damaged file, run as they stand: broken off half-way they leave the damaged file in place, they put nothing into a folder or behind a link that stands there, and with a damaged `alive.json` the search names no whole job. An amount with too many decimals is unreadable, a zero included |
| `tests/lookup.rs` | The look-up against a provider made of files: what each request holds, winding down by time and by cost, what is reserved and when it is on disk, what is counted after an answer, an error, a cut and a kill, what follows each kind of answer, the page with its sources, a page that tries to steer the model, and a missing or unfit key. The README's first values and its commands for the key are run as they stand there |
| `tests/connection.rs` | The HTTP client against a listener of the test: path and headers, `cancel` and the time limit close the connection, no redirect is followed, no proxy is used, errors are told apart |
| `tests/edges.rs` | Rare turns of the look-up: a call left open by an earlier answer and a result without its call are not sent back; a page left out like this is not counted among the sources; a kept text is the page once the search winds down; a number of searches from before the search does not count; a service that fails during a request leaves its reservation; a key file that is too long is refused; a provider that cannot be reached costs nothing |
| `tests/outputs.rs` | Each command in each state this program can reach, compared with `tests/fixtures/outputs/*.json`. D, F and times are replaced by fixed values of the same type, since they differ on each run and F would hold a machine's path |
| `tests/talk_bounds.rs` | The helper. First, with nothing of shirabe, that the system can hold such limits at all. Then each forbidden act, on files, logins and sockets made for the test: done outside before and after, refused inside, also once the helper has become its own program again (macOS). Each layer of Linux alone, and a helper whose parent is not the one named (Linux only). No talk where an act succeeds, where the limits cannot be set and where the helper says nothing, while look-ups go on. The key is in the header alone, and nothing of the service's environment reaches the helper. `cancel`, the time limit and a killed service end a silent helper, each with its cost. What a helper may not say ends the question, and nothing it wrote is in the log. It needs the internet: one connection to the host of the crates, and a line to an address that leads to nobody |
| `tests/talk_deaths.rs` | A helper that dies: before its first word or at the tries the talk is off, look-ups go on, and the reason says how far it came and how it ended. A panic inside the limits of macOS says its first line and ends the process in order. At a question that ends as `failed`, `error`, with what was reserved |
| `tests/talk_memory.rs` | The limit to the helper's memory. First, with nothing of shirabe, that the system can hold one. An answer of 64 MiB after 60 MiB of paused results comes through in the helper of shirabe; on Linux its most memory goes into the log of the test, and its limit is read from `/proc`. A helper with a limit of 256 MiB that takes more is ended: `failed`, `error`, with what was reserved, and the log names the limit. The look-up beside it goes on, and the next question is answered |
| `tests/talk_edges.rs` | Rare cases of the talk: an error whose name is not in the provider's documents leaves no word of it in the log; settings that are far too long turn the talk off while look-ups go on; a hundred thousand sources are told apart in time, and as many results matched with their calls; what stands after the most characters is left out with its sources; an address with a malformed host is no source |
| `tests/talk_kind.rs` | The talk, against a provider made of files. A call of any other tool, at the provider or here, is never run: programs named `makiba`, `gh`, `git` and `curl` stand ready and leave no trace. What is handed over goes out as material and counts with its labels. Parts and sources. Each limit at two values, and `met` for each. The month over `forget`, a restart, another currency and a file mended in between. Both kinds side by side. Each fault of `talk.toml` turns the talk off while look-ups go on. The log holds no word of the provider's. What the README gives as values, and as the line for a damaged file, is run as it stands. The outputs are compared with `tests/fixtures/outputs-talk/*.json` |

- The shortest time limit is a full minute. The service code therefore takes the length of a minute, of the 60 s and of the 30 s from the program that runs it: `shirabe` always gives the real ones, the stand-in those in its files.
- That an `ask` has passed its first checks is shown by its reading: the test sends more than a pipe can hold and keeps stdin open.
- The held lock shows that no `ask` gets past it. It cannot prove that both calls have reached it; the many rounds are there for that.
- The outputs for the state `question` and the reason `no_answer` cannot come up yet. Issue 3 adds them. Those for `provider_limit` and for pages cut or written early (`done-cut`, `done-early`) come from the stand-in provider, and the pages say so.
- No test shows TLS to the real address, since that would send a request to the provider, nor that a real model does not obey a hostile page.
- No test shows a real start by systemd or launchd, a start after a reboot, or the core size on macOS.
