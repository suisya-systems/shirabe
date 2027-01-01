# shirabe
Looks into one question and returns one page with its sources

shirabe is a small resident program for Linux and macOS. It takes one job at a time from one caller, a program of the same person on the same machine, which runs shirabe's command. It asks a Claude model over Anthropic's API, which searches the web and fetches pages, keeps the job and says what became of it. It opens no port. A second kind of job, a short question of a talk, can run beside a look-up; it is [off until you turn it on](#the-talk).

Each look-up costs money, and what is asked leaves the machine: read [What leaves the machine](#what-leaves-the-machine) and [What it costs](#what-it-costs) first. How it all works is in [docs/design.md](docs/design.md).

**It has not yet been tried with a real key.** All that is said here of the provider is taken from its documents.

## Set it up

Do it in this order. The key comes last: without it no request is sent.

1. Install the program (Rust 1.89 or later, and a C compiler):

   ```sh
   cargo install --locked --path . --bin shirabe
   ```

2. Write the settings into `~/.config/shirabe/settings.toml`, on both systems. All are needed; these are the first values:

   ```toml
   most_minutes = 60            # whole minutes: ceiling for a job's time
   most_cost = 5.00             # at most 6 decimals: ceiling for a job's cost
   most_wait_hours = 72         # whole hours: ceiling for the wait for an answer
   currency = "USD"             # three capital letters: of the ceiling and the prices
   wind_down_percent = 75       # 1 to 99: at this share of a job's time or cost it stops searching and writes the page
   model = "claude-opus-5-6"
   prices.input = 4.00          # per 1,000,000 tokens, as are the next three
   prices.cache_write = 5.00    # the price for 5 minutes
   prices.cache_read = 0.20
   prices.output = 20.00
   prices.search = 10.00        # per 1,000 searches
   request_searches = 2         # the most searches in one request
   request_fetches = 1          # the most pages fetched in one request
   page_tokens = 5000           # the most tokens of a fetched page
   answer_tokens = 4000         # the most tokens the model writes at a time
   ```

   The prices are those of Claude Opus 5.6 on 2026-12-31. shirabe never looks them up: if the provider changes them, or you change `model`, change them too. For a model with two steps of prices, such as Claude Haiku 5.5, enter the higher ones. The model must accept the setting `effort`: Claude Opus 5.6 and Claude Sonnet 5.6 do, Claude Haiku 4.5 does not.

   The last four values are guesses until they have been measured with a real key.

3. Let the system start the service.

   Linux, with systemd. The last line lets it start before you log in:

   ```sh
   mkdir -p ~/.config/systemd/user
   cp service/shirabe.service ~/.config/systemd/user/
   systemctl --user daemon-reload
   systemctl --user enable --now shirabe
   loginctl enable-linger
   ```

   macOS. It starts when you log in, not before:

   ```sh
   mkdir -p ~/Library/LaunchAgents
   cp service/shirabe.plist ~/Library/LaunchAgents/
   launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/shirabe.plist
   ```

4. See that it runs. This prints the desk's name, its folder and the ceilings:

   ```sh
   shirabe who
   ```

5. Put the key in its place, as the next section says, once the calling program is ready too.

## The workspace, its spend limit and the key

You need an organization in the [Claude Console](https://platform.claude.com) and must be an admin of it.

1. Make a workspace for shirabe alone. Do not take the default one.
2. Set a monthly spend limit for that workspace, in its limits. This is the only limit that does not go by shirabe's own figures, so it is the outer bound of what shirabe can cost you. When it is reached, jobs end as `failed`, `provider_limit`.
3. Make an API key in that workspace, for shirabe alone.
4. Put it into the folder with these commands. They wait for the key and show nothing while you paste it; then press Enter. So it is in no command's arguments and not in the shell's history.

```bash
# In bash: type `bash` first if your shell is another one.
# Linux; on macOS: folder=~/Library/Application\ Support/shirabe
folder=~/.local/share/shirabe
(set +xa; umask 077; cd "$folder" && unset key && rm -f key.new && IFS= read -rs key &&
  printf '%s\n' "$key" > key.new && [ ! -d key ] && mv -f key.new key)
```

The key counts from the next job on, without a new start of the service. The same commands put a new key in place of an old one. To take it away, delete the file `key` in the folder, and the key itself in the Console.

The file must be a plain file, open to you alone. If there is no key, or shirabe does not take the file, no request is sent, the job ends as `failed`, `error`, and the service's log says why. It says so at its start too.

shirabe sends the key to `https://api.anthropic.com` and to nowhere else. No setting changes that address, and a proxy named in the environment is not used.

## What leaves the machine

- **The whole request of a job goes to Anthropic.** Words of it can stand in the search queries and in the addresses that are fetched, so search services and web sites can see them too.
- **A web page can try to steer the model**, for example to put words of the request into the address of another page. The model has no file, no shell and no tool but search and fetch, but this risk stays; the provider's own page on web fetch warns of it.
- So **ask nothing with shirabe that must not leave the machine.**
- Claude Opus 5.6 requires that the provider may keep the data for 30 days. An organization with zero data retention gets an error for each request unless the provider has made it eligible. For another model, see that model's page.

`forget` erases a job's texts from this machine. It does not reach what was sent.

## What it costs

Before each request shirabe works out the most it may cost, writes that down, and sends the request only if it fits into what is left of the job's cost. After the answer the real cost takes its place, by the provider's own count of tokens and searches and your `prices`.

- With the first values above, the first request of a short question reserves about 0.88 USD. **A job with a cost of less than about 0.89, more for a longer question, sends nothing and ends as `failed`, `cost`, at cost 0.** One with 1.00 gets one request that searches, and then its page; one with 5.00 gets more. The real cost should be well below what is reserved. Smaller values for `request_searches`, `request_fetches`, `page_tokens` and `answer_tokens` reserve less.
- **It is an estimate, not a ceiling.** The provider does not say how large search results are, `page_tokens` does not hold for a PDF, and the model may try more often to search beyond `request_searches` than shirabe reckons with. So a job can pass its limit by part of one request.
- A request that was cut off, by `cancel`, by the time limit or by a restart, counts with all that was reserved for it, since nobody can say what it really cost.
- A request that is under way when `wind_down_percent` is reached runs on; only the next one no longer searches.

## The talk

> **The talk is off until you turn it on.** It needs `talk.toml`, a key and an amount that you have decided on. With these in place it sends talk questions, and they cost money.
>
> Without `talk.toml` the talk is off, and that is its normal state. `shirabe who --kind talk` says `off` and names every setting as unset, and the service's log says at each start that the talk is off because there is no such file. Look-ups are not touched by it.

A talk question is a short question with what was said before it: a summary, at most five earlier exchanges and at most three recorded decisions. The model may search the web and has no other tool, not even one to fetch a page. If it asks for another one, nothing is run and the question ends as `failed`, `tool`. The answer comes in parts, each either `cited` with its sources or `explained`. One talk question and one look-up can be at work at the same time.

Its settings are in a file of their own, `~/.config/shirabe/talk.toml`. If one is missing or wrong, the talk is off and `shirabe who --kind talk` names it; the look-ups go on. These values were chosen by judgment. **They are neither measured nor recommended:**

```toml
most_minutes = 3             # whole minutes: ceiling for a question's time
most_cost = 0.50             # ceiling for a question's cost
most_characters = 8000       # ceiling for the characters handed in, and for those of the answer
month_cost = 10.00           # for all talk questions of a month together
currency = "USD"             # of the amounts and the prices
wind_down_percent = 75       # 1 to 99: from this share of the time on it no longer searches
model = "claude-sonnet-5-6"
prices.input = 2.00          # per 1,000,000 tokens, as are the next three
prices.cache_write = 2.50    # the price for 5 minutes
prices.cache_read = 0.10
prices.output = 10.00
prices.search = 10.00        # per 1,000 searches
searches = 2                 # the most searches for one question
answer_tokens = 4000         # the most tokens the model writes at a time
tokens_per_character = 1.25  # a guess, for Japanese
fixed_tokens = 2000          # a guess: what each request holds besides its texts
search_tokens = 10000        # a guess: what one search brings
```

The prices are those of Claude Sonnet 5.6 on 2027-01-01.

- **All that is handed over goes to Anthropic**, the summary, the earlier exchanges and the decisions included, and words of it can stand in search queries. What is said under [What leaves the machine](#what-leaves-the-machine) holds here too.
- **`most_cost` and `month_cost` are limits on starting, not ceilings.** A request is sent only if its estimate fits into both. With the values above, a question with 8000 characters handed in reserves about 0.49 USD. The provider may let the model run more often than shirabe reckons with; by the same guesses one question could then cost about 1.60. The answer is still handed on, and says in `met` that a limit was passed.
- **`month_cost` goes by shirabe's own count**, in months of UTC. A question counts in the month in which it began, also after `forget`. Look-ups do not count in it. Each currency has a count of its own: after a change of `currency` the new one begins at 0, and if you change it back, the first count goes on.
- **The workspace's spend limit is shared.** Both kinds use the same key, so either can use it up, and then both end as `failed`, `provider_limit`.

### What holds the talk

What the provider answers to a talk question is read by a small helper process, a new one for each question. It cannot open, change or delete your files, look into your other programs, start a second program or reach any address. All it has is one line to the service, and it never gets the key. Its memory has a limit of 2 GiB: on Linux it is refused more, on macOS it is stopped once it is seen to hold more. The question then ends as `failed`, `error`. At its start the service lets the helper try the forbidden things on itself. If one works, or the limits cannot be set, the talk stays off; look-ups go on. One thing is not tried on macOS, the search for a host's name: macOS ends a program that tries it inside the limits. The ways to an address are tried there: the system's name service, a connection and a single message.

What this does not hold:

- All that is handed over still goes to Anthropic, and words of it can stand in search queries.
- The answer can be wrong, or can try to talk you into something. The limits hold the program, not the words. A helper that was taken over could write a false answer and name a real source for it.
- Look-ups have no such helper. The service reads their answers with all of your rights.
- The helper reads what an answer cost. One that was taken over could report too little, and so send more requests within the question's time than your amounts allow. The outer bound is the workspace's spend limit.
- macOS has no limit to memory that fits, so there the service looks at the helper 50 times a second. Between two looks it can hold more than 2 GiB. A helper in which somebody else's code runs could hide memory from this, and so use up that of the machine until its question ends, or for longer if the service was killed by force (`kill -9`).
- On macOS the helper can still learn a few facts about the machine: the names in the root folder, the disks, who is logged in, the machine's own number and serial number, and the settings it starts with.
- A fault in the limits of Linux or macOS themselves. Apple calls `sandbox-exec`, which sets them on macOS, deprecated: a later macOS may drop it. Then the talk goes off and says so.

It needs macOS, or Linux 5.13 or later on x86_64 with Landlock switched on.

**If `shirabe who --kind talk` names `bounds`**, the limits do not hold on this machine, and `why` says what was wrong: how far the helper came, how it ended, and the first line that it or the system said about it. No setting changes that. If shirabe was just updated, start the service again. If it came with an update of the system, wait for a version of shirabe that fits it, or take `talk.toml` away: the look-ups need none of this.

## Change a setting

Edit the file, then start the service again. Until then the old values count.

```sh
systemctl --user restart shirabe                 # Linux
launchctl kickstart -k gui/$(id -u)/shirabe      # macOS
```

A job at work at that moment ends as `failed`, `interrupted`. A setting that is unset, unreadable, zero or negative stops the service. It is then not started again by itself; `shirabe who` names the setting. Mend it and give the same command. A job that waited while `currency` was changed is not begun: it ends as `failed`, `error`.

## Stop and start it

```sh
systemctl --user stop shirabe                    # Linux
systemctl --user start shirabe

launchctl bootout gui/$(id -u)/shirabe           # macOS
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/shirabe.plist
```

What the service has to say is in `journalctl --user -u shirabe` on Linux and in `~/Library/Logs/shirabe.log` on macOS. No text and no key of a job is ever in it, nor the provider's key.

On macOS a service that was ended by force (`kill -9`) starts again only when you log in or start it by hand.

## Renew the list of certificate authorities

shirabe goes by a list of certificate authorities that is built into the program. Installing the same version again does not renew it. Every few months, and when no request reaches the provider any more:

```sh
cargo update -p webpki-roots
cargo install --locked --path . --bin shirabe
```

Commit the changed `Cargo.lock`, and start the service again.

## The folder

| System | Folder |
| --- | --- |
| Linux | `~/.local/share/shirabe` |
| macOS | `~/Library/Application Support/shirabe` |

It holds the record of all jobs and the provider's key. It is open to you alone; if it is open to others, or is a link, shirabe stops and says so. Stop the service before you move the folder.

### Leave it out of the machine's backup

shirabe makes no backup, and `forget` erases a job's texts from this folder. It cannot erase them from a backup of the whole machine, so leave the folder out of it.

- macOS, Time Machine. The mark stays with the folder:

  ```sh
  tmutil addexclusion ~/Library/Application\ Support/shirabe
  tmutil isexcluded ~/Library/Application\ Support/shirabe
  ```

- Linux: add `~/.local/share/shirabe` to what your backup program leaves out, for example `--exclude` of `restic`, `borg` or `rsync`.

A backup that was made before still holds what was in the folder then.

## Mend a damaged job file

Each job is one file, `jobs/<key>.json` in the folder. If one is damaged, the service runs on and says in its log how many it cannot read. The commands that need that job fail. If it is the newest job, every new `ask` fails too, because nobody can say whether that job has ended.

1. Stop the service, as above.
2. Find the file. Put your folder in the first line:

   ```sh
   cd ~/.local/share/shirabe
   desk=$(sed 's/.*"desk":"\([0-9a-f]*\)".*/\1/' record.json)
   for file in jobs/*.json; do
     shirabe show --desk "$desk" --key "$(basename "$file" .json)" 2>&1 >/dev/null |
       grep -Eq 'the file of a job (is damaged|is not|does not)' && echo "$file"
   done
   ```

   It names only files that are damaged themselves. If it names none and `shirabe show` still fails, go by what `show` says: a file that cannot be read for its permissions is not damaged, and a damaged `alive.json` is written anew when the service starts.

3. Put this in place of the file, with its name in the first line:

   ```sh
   file=jobs/THE-KEY.json
   (umask 077; cat > mended) <<'END' && [ ! -d "$file" ] && mv -f mended "$file"
   {"state":"forgotten","taken":true,"worked_seconds":0,"cost":"0.00","cost_final":true}
   END
   ```

   If there is a folder, or a link to one, where the file should be, this changes nothing. Then stop the calling program too, move that thing away with `mv "$file" elsewhere`, and give the commands above again.

   The damaged file stays until the new one takes its place. Do not delete it first: the commands work while the service is stopped, so an `ask` could come in between.

   If you know what the job had cost, write that in place of `0.00`: the caller counts with it.

   For a talk question, use this line instead. Put in the month in which it began (UTC), its currency and what it had cost, else the month's amount no longer counts it:

   ```json
   {"kind":"talk","state":"forgotten","taken":true,"worked_seconds":0,"cost":"0.00","cost_final":true,"month":"2027-01","month_currency":"USD"}
   ```

4. Start the service.

**What this means for the key.** Mended like this, the key stays closed: `show` says `forgotten`, and an `ask` with that key is refused. The job's request and page are gone.

**Do not just delete the file.** That makes the key usable again: shirabe then knows nothing of the job, `show` says `none`, and an `ask` with the same key is taken as a new job, which works and costs a second time.

**A copy of the file from before** can take its place too, while the service is stopped, if it says `done`, `failed`, `cancelled`, `forgotten` or `working`. The key stays closed. One that says `working` ends as `failed`, `interrupted`, and its cost is the one at the time of the copy. If you had told shirabe to forget that job after the copy was made, its texts come back with it, so forget it again.

**Do not put back a copy that says `waiting`.** The job may have worked since then; it would work and cost a second time. Use the line in step 3.

If `record.json` is lost or damaged, or the folder `jobs` is lost, the service stops and makes nothing new in its place. Stop the calling program too before you put anything back, and start it again last.

- **`record.json`**: any copy of this desk's own file will do. The keys are in `jobs`, so none becomes usable again.
- **`jobs`**: a copy will do only if you are sure that no job was asked, cancelled or forgotten after it was made. A key that the copy does not know is usable again: an `ask` with it is taken as a new job and costs a second time.
- After either, and before you start the service, forget each job that says `waiting`; it may have worked since the copy was made. `grep -l '"state":"waiting"' jobs/*.json` names their files, and the command is `shirabe forget --desk D --key K`.

**If you are not sure, begin anew:** move the folder away and start the service. It makes a new desk with a new name. The new desk knows none of the old keys, but every call that still names the old desk is refused.

## Work on it

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --no-fail-fast
```

`shirabe-stand-in` is the same program with a look-up that the tests steer, or with the real one against a stand-in of the provider. It is not for use, and it never opens the key. No test sends anything to the provider. The tests in `tests/connection.rs` and `tests/talk_bounds.rs` listen on a port of 127.0.0.1. Those of the talk start helpers inside the real limits, so they fail inside another sandbox; `tests/talk_bounds.rs` also needs the internet. On macOS it and `tests/talk_deaths.rs` leave a few crash reports of `shirabe-stand-in`, which dies in them on purpose. What each command prints in each state is kept in `tests/fixtures/outputs/`, and for the talk in `tests/fixtures/outputs-talk/`.
