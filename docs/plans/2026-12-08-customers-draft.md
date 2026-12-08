# Customers: where they are stored, the customer tables, and the ways to add them

State: **Draft, 8 Dec 2026. Not reviewed, not approved. Read-only research: nothing was compiled or run.**
Only the owner approves. Listed in `docs/plans/README.md` as a draft.

Words used here:
- **Customer**: one person the company talks to. One row in `customers`.
- **Contact**: one way that person reaches the company: a channel and their id on it. `whatsapp` and
  `420777123456`, or `web` and the `sub` of their web token. One customer can have several.
- **Scope**: the name facts are filed under. Today it is the session id without its bot: `whatsapp/420777123456`
  (`app/src/factory.rs:1147`).
- **wa_id**: the id Meta puts in a WhatsApp message for the sender. For a Czech number it is the number as digits
  with the country code and no plus (to be confirmed, section 15).

## 0. The short answer, and what the owner decides

1. **Database: stay on SQLite, in the same `ns.sqlite` file.** Postgres buys nothing on one PC and costs a
   rewrite of the store. Section 2 says what would change this.
2. **Tables:** `customers` (the person), `customer_contacts` (their number or web id, the key that ties a customer
   to sessions, facts and the inbox), `customer_consents` (a history of opt-ins and opt-outs),
   `customer_imports` (one row per import run), `customer_erasures` (a count of what was erased, no names).
   No existing table changes.
3. **First way to add customers:** they appear by themselves on their first WhatsApp message, and
   `ns-app customers import <file>` adds a list (dry run by default, a file of rejected rows). The admin page
   (paste from Excel, preview, apply, edit one by hand) comes next and reuses the same code.
4. **Needs the owner's yes:** one new crate, one new dependency (`csv`), two ports and about 20 public types in
   `core`, a Customers tab that makes the admin page open the database, and the answers in section 13.

## 1. Goal and scope

Done means:
- Every WhatsApp sender has a customer row from their first message, written in the same transaction as the
  message.
- A list of customers (CSV file, or cells pasted from Excel) can be checked and added from the command line and
  from the admin page. Bad rows are reported with the reason. Running the same list twice changes nothing.
- One customer can be added and edited by hand.
- One customer's data can be exported to a file and erased, in one command each.
- Consent is recorded with its date and source.

Out of scope:
- Sending messages the customer did not start (templates, campaigns). Serve only replies today. Consent is
  recorded now and enforced by the plan that adds sending.
- Reading "STOP" in a message and recording an opt-out by itself.
- XLSX files, an HTTP API, pulling customers from the shop's API. Section 7 says why.
- Sharing facts between a person's WhatsApp number and their web login (Q5).
- Showing conversations in the admin page.
- Moving old hashed customers. There are none. Part B of the WhatsApp plan is being rewritten without it.

## 2. Database recommendation

**Stay on SQLite. Same file.**

| What matters | SQLite, same file | Postgres |
|---|---|---|
| One-PC install | Nothing to install. The store is a file | A Windows service to install, patch, secure and back up |
| Crash safety | WAL with `synchronous = FULL`, already pinned and tested (`lib.rs:377-382`, D1) | Also good |
| Customer and message in one transaction | Yes. This is what keeps "nothing lost" and makes erase all-or-nothing | Yes, after every store is rewritten |
| Other processes on the file | Many readers and one writer at a time. A second writer waits up to 5 s (rusqlite 0.41 sets this on open: `inner_connection.rs:90` in the registry source) | Many writers |
| Backup | One file, copied with `VACUUM INTO` while serve runs. Never copy the raw file while serve runs | `pg_dump`, a schedule, a password |
| 100,000 customers | Small. About 30 MB with indexes (estimate). The event log is the big table, not this one | Small |
| Several machines | No. One host only | Yes |
| Cost to adopt | None | `crates/memory-sqlite` is about 3,500 lines tied to SQLite (FTS5 search, vectors as blobs, the inbox). A rewrite, plus an async driver as a new dependency. Weeks |

Alternatives considered:
- **A separate SQLite file for customers.** Rejected. The number is already in session ids, fact scopes and the
  inbox (owner, 7 Dec), so a second file separates nothing. And SQLite in WAL mode does not commit two files as
  one: a crash could leave a customer in one file and their message in the other.
- **Postgres now.** Rejected for the table above.
- **A hosted CRM as the customer list.** Rejected for now: a paid outside service holding personal data, and the
  webhook would depend on its uptime. The import can take a list exported from one.

**What would change the recommendation** (any one of these):
- Serve must run on two or more machines against the same data (failover or load).
- Writes queue up: a webhook store that waits more than about 1 s for the write lock, seen in the logs.
- Another program on another machine must read or write customers directly.
- The file passes about 50 GB, where a backup copy takes too long.

The design keeps that move cheap. Everything goes through ports in `core`, the new tables use plain column types,
and no code outside `memory-sqlite` writes SQL.

Rules that follow from staying on SQLite:
- Keep `ns.sqlite` on a local disk. Not a network share and not a folder that OneDrive syncs. WAL needs a local
  disk.
- An import writes in small transactions (500 rows), so a webhook write never waits near the 5 s limit.
- Encryption at rest is the disk's job: BitLocker (Q14).

## 3. The tables

All in `ns.sqlite`, created with `IF NOT EXISTS` by a new `ensure_customers` called from `SqliteStore::open`,
as `ensure_inbox` is (`lib.rs:404`). Times are unix milliseconds, as `Timestamp` is (`core/src/event.rs:30-32`).

```sql
CREATE TABLE IF NOT EXISTS customers (
    id           INTEGER PRIMARY KEY AUTOINCREMENT, -- CustomerId. Never reused, also after an erase
    name         TEXT,                -- as the company wrote it, or empty
    email        TEXT,                -- lower case, or empty
    language     TEXT,                -- 'cs', 'en', or empty
    external_ref TEXT,                -- the company's own id for them (the shop's customer id), or empty
    note         TEXT,
    source       TEXT    NOT NULL,    -- 'first_contact' | 'import' | 'manual'. Stored words, never renamed
    import_id    INTEGER REFERENCES customer_imports (id),
    created      INTEGER NOT NULL,
    updated      INTEGER NOT NULL,
    last_seen    INTEGER              -- their last incoming message. NULL: imported, never wrote
);
CREATE UNIQUE INDEX IF NOT EXISTS customers_external_ref
    ON customers (external_ref) WHERE external_ref IS NOT NULL;
CREATE INDEX IF NOT EXISTS customers_last_seen ON customers (last_seen);   -- retention (C9)

CREATE TABLE IF NOT EXISTS customer_contacts (
    channel     TEXT    NOT NULL,     -- 'whatsapp' | 'web': the middle part of a session id
    subject     TEXT    NOT NULL,     -- whatsapp: the wa_id, digits. web: the token's `sub`
    customer_id INTEGER NOT NULL REFERENCES customers (id),
    added       INTEGER NOT NULL,
    PRIMARY KEY (channel, subject)    -- one contact belongs to exactly one customer
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS customer_contacts_customer ON customer_contacts (customer_id);

CREATE TABLE IF NOT EXISTS customer_consents (      -- a history. Rows are added, never changed
    id       INTEGER PRIMARY KEY,
    channel  TEXT    NOT NULL,
    subject  TEXT    NOT NULL,
    purpose  TEXT    NOT NULL,        -- 'service' | 'marketing'
    state    TEXT    NOT NULL,        -- 'granted' | 'withdrawn'
    at       INTEGER NOT NULL,        -- when the customer said so
    recorded INTEGER NOT NULL,        -- when this row was written
    source   TEXT    NOT NULL,        -- 'import' | 'manual'
    evidence TEXT                     -- 'web form 2 Nov 2026', or the import file and row
);
CREATE INDEX IF NOT EXISTS customer_consents_current
    ON customer_consents (channel, subject, purpose, id);

CREATE TABLE IF NOT EXISTS customer_imports (
    id INTEGER PRIMARY KEY, at INTEGER NOT NULL, source TEXT NOT NULL,   -- 'cli' | 'admin'
    file_name TEXT, file_hash TEXT NOT NULL,                             -- SHA-256 of the input
    rows INTEGER NOT NULL, added INTEGER NOT NULL, updated INTEGER NOT NULL,
    unchanged INTEGER NOT NULL, rejected INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS customer_erasures (      -- proof that an erase ran. Holds no name and no number
    id INTEGER PRIMARY KEY, at INTEGER NOT NULL,
    events INTEGER NOT NULL, facts INTEGER NOT NULL, inbox INTEGER NOT NULL, reason TEXT
);
```

`open` also sets `PRAGMA foreign_keys = ON`, so the `REFERENCES` are checked (Q17). No table has a foreign key
today (read: every `CREATE TABLE` in `lib.rs` and `inbox.rs`), so nothing else changes.

### How a customer ties to the rest

The contact is the key. Nothing existing gains a column.

| Existing thing | Its key today | How it reaches the customer |
|---|---|---|
| Session | `<bot>/<channel>/<subject>` | Drop the bot: `(channel, subject)` is the contact |
| Facts | scope `<channel>/<subject>` | The scope is the contact, written with a `/` |
| Summaries (`session_digests`) | `session_id`, `scope` | As above |
| Inbox | `(platform, customer)` | `platform` is the channel, `customer` is the subject |

- **One customer, several bots:** `sales/whatsapp/420777123456` and `returns/whatsapp/420777123456` are two
  conversations of one contact. Facts are already shared between them (S4d).
- **One customer, several channels:** two rows in `customer_contacts` with one `customer_id`. They are linked by
  hand (C7), because nothing proves a web login and a number are one person. Their facts stay two sets (Q5).
- **The turn path does not read these tables.** A session id and a scope are still worked out from the message
  alone. So replay, the engine and the pumps are untouched.
- **Search** in the list: by number is a range read of the primary key. By name is a `LIKE` over `customers`.

### Chats with no customer yet

Added 8 Dec, on the owner's question ("what if someone writes on the web anonymously").

**A conversation never needs a customer.** Sessions, facts, summaries and the inbox are keyed by the session and
the scope, and the turn path never reads these tables. A chat with nobody behind it works exactly as today.

- **How an anonymous web visitor gets a session today.** In production the web chat takes only a token the
  company's own website mints (`docs/connecting-clients.md`, "Where the token comes from"). For a visitor who is
  not logged in, the website mints one with a random visitor id it keeps in a cookie, e.g. `sub = v-7f3a9c...`.
  The session is `<bot>/web/v-7f3a9c...`. The same browser comes back to the same conversation; a cleared cookie
  is a new visitor. A website with no back end of its own cannot mint a token, so it cannot host the chat today.
  Serve minting visitor tokens itself would be a new route and a decision of its own (Q19).
- **No customer row for an anonymous visitor.** Rows are made only for someone identified: a WhatsApp sender, an
  imported list, or a person added by hand. Most anonymous visitors write once and never again, and a row each
  would fill the table with people the company cannot name (GDPR's data minimisation).
- **Becoming known later.** Two ways, both adding a contact `(web, v-7f3a9c...)` to a customer, never merging
  histories or facts (Q5):
  - the visitor logs in on the website, and the website says which visitor id that browser had (a later claim in
    the token; not built here);
  - the admin links the conversation to a customer by hand (C7), for example after the visitor typed their name or
    number into the chat.
- **Never linked by what was typed.** A number or email typed into the chat proves nothing: anyone can type
  someone else's number. It stays a fact of the anonymous conversation. The admin page may suggest "this matches
  customer X", and a person decides.
- **WhatsApp is never anonymous.** Every sender has a BSUID (the WhatsApp plan, section 0 and N14). The first
  message makes a customer with the contact `(whatsapp, <BSUID>)`, plus `(whatsapp_phone, <number>)` when Meta
  sent the number. An imported number then finds that customer. (This replaces section 4's "match an incoming
  wa_id by plain equality" as the key: the number becomes the second contact; N14 answered yes on 8 Dec.)
- **Retention.** Anonymous conversations are the first candidates for deletion after a quiet period (Q13).

### What is deliberately not here
- No free-form extra columns. An import column the table does not know is reported and dropped. Keep only what
  is needed (GDPR's data minimisation; confirm with a lawyer).
- No `blocked` state, no tags, no segments. A column can be added later with `ALTER TABLE ADD COLUMN`.
- No copy of the number in `customers`. It lives once, in the contact.

## 4. Numbers: one written form

A number is stored as **digits only, country code first, no plus**: `420777123456`. This is E.164 (the
international standard, at most 15 digits) without its `+`. Reasons: it is the form the inbox already holds
(`InboxMessage.customer`), and a session segment may not hold a `+` (`crates/identity/src/vocabulary.rs:122-127`).

`Phone::parse(text, default_country)`, a method on a new type in `core`:
1. Remove spaces, no-break spaces, `-`, `.`, `/`, `(`, `)`.
2. A letter or a comma left over (`4,20777E+11`: Excel rewrote the cell) is refused, with the advice to format
   the column as text.
3. A leading `+` or `00` is removed: the rest is the full number.
4. Otherwise: digits that start with the default country code and are 11 to 15 long are taken as the full
   number. Anything else has one leading `0` removed and the default country code put in front.
5. The result must be 8 to 15 digits and not start with `0`. With `420` it must be 12 digits.

So `+420 777 123 456`, `00420777123456`, `420777123456` and `777 123 456` all give `420777123456`, and match an
incoming wa_id by plain equality. The default country code is `[customers] default_country = "420"` (Q6).

Limits, stated plainly:
- Rule 4 is right for Czech and Slovak lists. A list with many foreign numbers written without a country code
  needs a phone-number library; that is the upgrade (`shortcut:` comment at the site).
- Meta's wa_id differs from the dialled number in a few countries (Brazil, Mexico and Argentina are the known
  cases; not checked). An imported number from there would not match, and the sender would get a second
  customer row on their first message. Merging two customers by hand (C7) is the fix.
- An incoming wa_id is stored as sent, also when `Phone::parse` would refuse it. The check on incoming ids is the
  WhatsApp plan's (digits, at most 20; hazard 4b.3).

## 5. Consent

- Two purposes: `service` (answers, messages about their order) and `marketing`.
- The state of a contact for a purpose is its newest row. **No row means unknown, never granted.**
- An import sets consent only from the file's own columns (`consent_service`, `consent_marketing`, `consent_at`,
  `consent_source`). A list without them adds customers with consent unknown.
- A withdrawal is one more row. The history stays, so the company can show when consent was given and taken back.
- Nothing is enforced yet, because serve only replies to a message the customer sent.

**To check against Meta's current documentation before any sending is built. Not asserted here:**
- whether a message started by the business needs a recorded opt-in, and what counts as one;
- the 24-hour window after a customer's message, and what may be sent inside and outside it;
- the template categories and whether `service` and `marketing` map onto them;
- whether Meta still always sends the sender's number. My recollection is that Meta announced usernames with a
  business-scoped user id that can stand in for the number. If so, a contact gets a second kind of subject. The
  table allows it; session ids by number (owner, 7 Dec) would need a second look. This is the WhatsApp plan's N13.

**To check with a lawyer:** the legal basis for loading an existing customer list and for messaging it (GDPR,
and the Czech rules on commercial messages), and what proof of consent to keep.

## 6. GDPR: export, erase, retention

**Export** (`ns-app customers export <number or id> --out <file>`): one JSON file with the customer row, their
contacts, the consent history, every fact and its history under each scope, every conversation on every bot, their
inbox rows and their summaries. Read-only.

**Erase** (`ns-app customers erase <number or id>`, asks for `--yes`): deletes, in one transaction, for each of
the customer's contacts:
1. every event of every session `<any bot>/<channel>/<subject>`, and its search-index entry;
2. the vectors of those events, facts and summaries (`embeddings`);
3. the summaries, the facts with their history, and the inbox rows (given-up rows included);
4. the contact, its consent rows, and the customer row.
Then one `customer_erasures` row with the counts.

**The hash chain.** Each conversation is its own chain (`EventLog` holds one session, `core/src/event.rs:385-408`;
the table key is `(session_id, id)`). Erase removes whole conversations, so every remaining chain still verifies.
Considered and rejected:
- **Blanking the text and keeping the rows.** The hashes of that conversation no longer match, so it would fail
  verification for ever, and the row count and times still describe the person.
- **Encrypting each customer's events and throwing the key away.** Keeps the chain, but changes the stored event
  format for every reader. Too large for this plan.

Found while reading, and fixed by the erase step:
- `events_fts` has only an insert trigger (`lib.rs:484-489`). A deleted event would stay in the search index. C6a
  adds the delete trigger.
- `purge_facts` deletes facts and leaves their vectors in `embeddings` (`lib.rs:1736-1740`). Erase deletes them.
- Deleted bytes stay in the file's free pages. Erase runs with `PRAGMA secure_delete = ON` and ends with a
  WAL checkpoint (the exact behaviour, also for FTS5, is to be read in the SQLite docs).

Not reached by erase, and listed in its output so the operator does them by hand:
- `NS_TRACE` files, the evolution ledger's session references, old backups, the seen file.
- Tool outputs kept in `artifacts`. That table has no session column (`lib.rs:394-397`). C6a first reads how an
  event names an artifact, then deletes the ones only this customer's events name. **Not verified.**

Known limits:
- Erase is refused while the customer has a message waiting or being answered in the inbox.
- A summary or learning pass that read the conversation just before can write a row just after. Erase is safe to
  run twice, and the command checks again after it finishes and says if anything came back.
- A customer who writes again after an erase is a new customer with a new id.
- No "never add again" list is kept (Q12): it would have to hold the number.

**Retention** (C9): `[customers] retain_days`. Once a day serve erases customers whose `last_seen` (or `created`,
if they never wrote) is older. Unset means keep, and serve says so at start. The period is the owner's call (Q13).

## 7. Ways to add customers

| Way | Build | Why |
|---|---|---|
| By themselves, on their first WhatsApp message | **First** (C3) | No work for anybody. In the message's own transaction |
| `ns-app customers import <file>` | **First** (C5) | Any size of list. Scriptable. The logic the page reuses |
| `ns-app customers add / list / show` | With C5 | One by hand without the page |
| Admin page: paste or file, preview, apply | Second (C7, C8) | The easy way for a person |
| Admin page: add and edit one, link a web id, merge two | Second (C7, C8) | |
| XLSX file | Not now (Q8) | Needs a spreadsheet library. Pasting cells from Excel covers it |
| HTTP API | Not now (Q10) | A new door to personal data on a public port. The CLI can be scripted |
| From the shop's API | Later, own plan | Being a shop customer is not WhatsApp consent |

**The import, the same for the CLI and the page:**
1. Read the text. UTF-8, with or without a byte-order mark. The separator is found from the first line: tab
   (pasted cells), `;` (Czech Excel) or `,`. The page decodes a Windows-1250 file in the browser before sending;
   the CLI refuses one and says "save as CSV UTF-8".
2. Match the header row to columns. Accepted names, any case: `phone`/`telefon`/`mobil`, `name`/`jméno`,
   `email`/`e-mail`, `language`/`jazyk`, `ref`/`id`, `note`/`poznámka`, and the consent columns. `phone` is the
   only required one. Unknown columns are named in the report and ignored.
3. Check each row: the number (section 4), the email's shape, the consent values. Two rows with one number: the
   first is kept, the second is rejected as "same number as row N".
4. Compare with the database: each good row is `add`, `update` or `unchanged`.
5. **Dry run is the default.** The CLI prints the counts and the first 20 rows of each kind and writes
   `<file>.rejected.csv` (row number, the row, the reason). `--apply` writes. The page shows the same as a
   preview with an Apply button; Apply sends the text again and the server works it out again, so a stale
   preview cannot be applied.
6. An existing customer: empty fields are filled, filled fields are left alone (`--on-existing fill`, the
   default; `skip` and `overwrite` exist). Consent columns always add a history row.
7. Writes go in transactions of 500 rows. A crash in the middle leaves whole batches. Running it again finishes.

Rejected rows are never stored in the database: they are data about people who did not become customers.

## 8. Where the code goes

| Crate | What | New public items (each needs a yes) |
|---|---|---|
| `core` | New `src/customer.rs`; two traits in `src/traits.rs` | `CustomerId`, `Phone`, `PhoneError`, `Contact`, `Customer`, `NewCustomer`, `CustomerEdit`, `CustomerSource`, `ConsentPurpose`, `ConsentState`, `Consent`, `OnExisting`, `Upserted`, `ImportId`, `ImportSummary`, `PersonalExport`, `Erased`, `EraseRefused`; traits `CustomerStore` and `PersonalData` |
| `memory-sqlite` | New `src/customers.rs`, `src/erase.rs`; three lines in `open`; `receive` in `inbox.rs` | `impl CustomerStore for SqliteStore`, `impl PersonalData for SqliteStore` |
| **new** `crates/customers` (`ns-customers`, pure logic, depends on `core` only, like `provenance`) | Reading a table, matching columns, checking rows, the report | `parse`, `ImportOptions`, `ImportPlan`, `PlannedRow`, `RejectedRow`, `RejectReason`, `ImportError` |
| `app` | New `src/customers.rs` (the subcommands), new `src/admin/customers.rs` and `ui/customers.js`, `[customers]` in `config.rs` | none public (binary) |
| root | `Cargo.toml`: the member, `csv = "1"`; `scripts/check-deps.mjs`: a rule for `ns-customers` | dependency `csv` (1.4.0 on crates.io today): quoted fields and line breaks inside a cell are easy to get wrong by hand |

The two ports, in `core/src/traits.rs`, errors `StoreError`, times passed in, as the `Inbox` port does:

```rust
#[async_trait]
pub trait CustomerStore: Send + Sync {
    async fn find(&self, contact: &Contact) -> Result<Option<Customer>, StoreError>;
    async fn get(&self, id: CustomerId) -> Result<Option<Customer>, StoreError>;
    async fn list(&self, query: &str, after: Option<CustomerId>, limit: usize) -> Result<Vec<Customer>, StoreError>;
    /// What `upsert` would do to each row. Writes nothing.
    async fn preview(&self, batch: &[NewCustomer], on_existing: OnExisting) -> Result<Vec<Upserted>, StoreError>;
    /// One transaction for the batch.
    async fn upsert(&self, batch: &[NewCustomer], on_existing: OnExisting, import: Option<ImportId>, now: Timestamp) -> Result<Vec<Upserted>, StoreError>;
    async fn edit(&self, id: CustomerId, edit: &CustomerEdit, now: Timestamp) -> Result<(), StoreError>;
    async fn link(&self, id: CustomerId, contact: &Contact, now: Timestamp) -> Result<(), StoreError>;
    async fn merge(&self, keep: CustomerId, other: CustomerId, now: Timestamp) -> Result<(), StoreError>;
    async fn record_consent(&self, consent: &Consent, now: Timestamp) -> Result<(), StoreError>;
    async fn consents(&self, contact: &Contact) -> Result<Vec<Consent>, StoreError>;
    async fn begin_import(&self, source: &str, file_name: Option<&str>, file_hash: &str, now: Timestamp) -> Result<ImportId, StoreError>;
    async fn finish_import(&self, id: ImportId, summary: &ImportSummary) -> Result<(), StoreError>;
}

#[async_trait]
pub trait PersonalData: Send + Sync {
    async fn export(&self, id: CustomerId) -> Result<PersonalExport, StoreError>;
    async fn erase(&self, id: CustomerId, reason: &str, now: Timestamp) -> Result<Result<Erased, EraseRefused>, StoreError>;
    async fn stale(&self, last_seen_before: Timestamp, limit: usize) -> Result<Vec<CustomerId>, StoreError>;
}
```

Alternatives considered:
- **Plain methods on `SqliteStore`, no port.** Less to approve. Rejected: the port is what lets a later Postgres
  store, or a tool that reads the customer's name, arrive without a redesign, and `app` tests can use a fake.
- **The import logic in `core`.** No new crate. Rejected: a file reader and a CSV dependency do not belong in the
  crate every other crate depends on.
- **The import logic in `app`.** Rejected: `app` only wires (project `CLAUDE.md`).
- **One port.** Rejected: export and erase work over the whole store, not the customer tables, and are built in
  a later step. Two traits let each step implement one whole trait.

## 9. Computations over data that grows

Sizes are assumptions: 100,000 customers, up to 200,000 contacts, 10 million events, an import file of up to
100,000 rows and 10 MB. No research pass was given; none is needed for these, they are key lookups and one pass.

| What | Problem | Solution | Cost at these sizes | Simpler option, and why not |
|---|---|---|---|---|
| "Do we know this sender?" on each message | Lookup by key | Primary key `(channel, subject)` | One index read and one small write per message | None simpler |
| Same number twice in one file | Deduplication | A hash map of numbers, one pass | 100,000 entries, a few MB | Sort and compare: no gain |
| Add, update or unchanged | Lookup per row | The same primary key, 500 rows per transaction | 100,000 lookups; about 200 commits, each one disk sync. Seconds (to be measured) | One transaction for the file: holds the write lock for seconds and makes a webhook store wait |
| The list and its search | Paged read | Paging by `id > last`; a number by key range; a name by `LIKE` | A scan of 100,000 small rows for a name: tens of ms (estimate) | `OFFSET` paging: slower the deeper the page. A word index for names: not needed below about a million |
| A customer's conversations, for erase and export | Match on the end of a key indexed from its start | Find each bot by a skip read of the `events` key (one seek per bot), then read `<bot>/<channel>/<subject>` by key | A few seeks, then that customer's rows only | `LIKE '%/whatsapp/420…'`: a pass over all 10 million events for every customer, and retention erases many a day. The bot list from the config: misses a bot that was removed |

Acceptance: query-plan tests (every statement on the message path and in erase is a `SEARCH`, none a `SCAN` of
`events`, `embeddings` or `inbox`), and two scaling tests: an import of 100,000 rows against 10,000 takes at most
15 times as long, and `receive` with 100,000 customers stored takes about as long as with 1,000 (within 3 times).

## 10. What must stay true

| Invariant | How the design keeps it |
|---|---|
| Nothing a customer sends is lost | The customer row is written inside `receive`'s transaction. A failure stores nothing and answers 503, and Meta sends again, as today. Imports never hold the write lock for long |
| One contact, one customer | The primary key. `link` and `merge` move contacts in one transaction |
| Replay and determinism | The turn path reads no customer table. Session ids and scopes are unchanged |
| An import can be repeated | Rows are matched by number; the second run reports every row unchanged |
| Erase is whole or not at all | One transaction over every table. Other conversations' chains are untouched |
| Several processes on the file | The page and the CLI use their own connection. WAL, the 5 s wait, short transactions |
| Numbers stay out of log lines | New log lines print `Phone::masked()` (last 4 digits) or the customer id. The CLI's own output and the page show the full number: that is the operator's screen, as `ns-app dump` is |
| Layers | `engine` is not touched. `app` parses arguments and calls `ns-customers` and the ports |
| No lock across an await | `customers.rs` follows `inbox.rs`: take the connection, run plain SQL, return |

## 11. Choices that are hard to undo

- **The contact is `(channel, subject)`, the same two words as a session id and a scope.** It ties customers to
  the session format, which is already stored. Chosen because it needs no column on any existing table.
- **Digits without a plus.** Stored. Chosen because the inbox and session ids already use it.
- **The stored words** (`first_contact`, `import`, `manual`, `service`, `marketing`, `granted`, `withdrawn`).
  Never renamed, as `GaveUp`'s words are.
- **The table and column names**, and `AUTOINCREMENT` ids. New columns can be added; these cannot be renamed
  cheaply once there is data.
- **The two ports and their types.** Public in `core`. One implementor each, two users (`app`'s CLI and page).
- **The import's column names.** People keep files. Names can be added, never removed.
- **The new crate and the `csv` dependency.**

## 12. Files and coupling

Existing: `Cargo.toml`, `scripts/check-deps.mjs`, `crates/core/src/{lib.rs,traits.rs}`,
`crates/memory-sqlite/src/{lib.rs,inbox.rs}`, `app/src/{main.rs,cli.rs,config.rs,serve.rs}`,
`app/src/admin/{mod.rs,ui/index.html}`, `docs/plans/README.md`, `CLAUDE.md` (the crate list).
New: `crates/core/src/customer.rs`, `crates/memory-sqlite/src/{customers.rs,erase.rs}`, `crates/customers/`,
`app/src/customers.rs`, `app/src/admin/customers.rs`, `app/src/admin/ui/customers.js`.

Coupling with work in flight:
- **The WhatsApp plan, Part B (being rewritten).** C3 edits `receive` in `inbox.rs`; the rewritten W0c edits
  `channel-http` and `app`. They do not touch the same lines. C1 to C5 do not wait for W0c: the inbox already
  stores the raw wa_id. Erase and export (C6) read sessions by number, so they land after W0c.
- **W1 to W5** edit `serve.rs`; C9 adds one task there. Build C9 after W4.
- Branch: `customers`, from `whatsapp-without-restart` once Part A is merged, or from main after it.

## 13. Steps

One step is one builder run and one commit with `node scripts/verify.mjs` green. Fast loop:
`cargo check -p <crate> --target-dir <own folder> -j 8`, `cargo test -p <crate> ...`, `cargo fmt -p <crate>`.

| Step | Crates | Gives later steps | Needs |
|---|---|---|---|
| C0 | none (reading) | Answers on Meta's ids and opt-in rules | |
| C1 | core | Every type and both ports. Lands alone | Q2, Q3 |
| C2 | memory-sqlite | The tables; `impl CustomerStore` | C1 |
| C3 | memory-sqlite | A customer on first message; `last_seen` | C2 |
| C4 | new `customers`, root | `nscustomers::parse` and the plan types | C1 |
| C5 | app | `ns-app customers import/add/list/show`; `[customers]` config | C2, C4 |
| C6a | memory-sqlite | `impl PersonalData`; the FTS delete trigger | C2, W0c |
| C6b | app | `ns-app customers export/erase` | C6a |
| C7 | app | The page's customer routes | C5 |
| C8 | app | The Customers tab | C7 |
| C9 | app | Daily retention | C6a, W4 |
| C10 | docs, app | `ns-app backup`, the operator notes, the index row | |

### C0: reading, no code (done 8 Dec)
Answered in the WhatsApp plan, section 0 ("N13 answered"). In short: every sender has a BSUID; the number can
be missing; opt-in must name the business and is not required to be recorded by Meta (local law may); the
24-hour window is unchanged; retries last 7 days. Brazil, Mexico and Argentina: only third parties describe a
wa_id that differs from the dialled number; Meta says only that the two "may not always match". So an import
matches against both `from` and `wa_id` when they differ.

### C1 (`crates/core`): the types and the two ports
Start here:
- Read: `traits.rs:616-764` (the `Inbox` port and `GaveUp`'s stored words: the model), `event.rs:1-35`,
  `lib.rs` (the module list and re-exports).
- Write: new `src/customer.rs` with the types of section 8 and `Phone::parse`, `Phone::masked`, `as_str`/`parse`
  for each stored word; the two traits at the end of `traits.rs`, as in section 8.
- Tests: `a_number_written_four_ways_is_one_number` (the four forms of section 4);
  `a_number_excel_rewrote_is_refused`; `a_czech_number_of_the_wrong_length_is_refused`;
  `a_national_number_takes_the_default_country`; `a_number_is_masked_to_its_last_four_digits`;
  `every_stored_word_reads_back` (with a match that stops a new variant compiling until it is listed);
  `the_customer_ports_are_object_safe`.
- Catches: an imported number that never matches a sender; a renamed stored word.
- Gate: `cargo test -p ns-core`, then verify. No other crate changes.

### C2 (`crates/memory-sqlite`): the tables and the customer store
Start here:
- Read: `inbox.rs:1-200` and `:434-520` (how a table, its words and its impl are laid out), `lib.rs:374-411`.
- Write: new `src/customers.rs` (`CREATE` as section 3, `ensure_customers`, `impl CustomerStore`); in `lib.rs`
  the `mod` line, the call in `open`, and `foreign_keys = ON`.
- Tests: `a_customer_is_added_then_found_by_their_number`; `the_same_batch_twice_changes_nothing`;
  `fill_leaves_a_filled_field_alone` and one each for `skip` and `overwrite`;
  `a_preview_writes_nothing`; `a_contact_belongs_to_one_customer`; `merging_moves_every_contact`;
  `consent_is_unknown_until_a_row_says_otherwise`; `a_withdrawal_keeps_the_history`;
  `a_contact_without_a_customer_is_refused` (the foreign key is on);
  `the_list_pages_by_id_and_finds_a_number_by_its_start`; `finding_a_contact_does_not_scan` (query plan);
  `a_store_from_before_customers_opens` (a file with the old tables only).
- Catches: two customers for one number; an import that overwrites hand edits; a silent scan.
- Gate: `cargo test -p ns-memory-sqlite`, then verify.

### C3 (`crates/memory-sqlite`): a customer on their first message
Start here:
- Read: `inbox.rs:64-95`, `:492-520`, the test helpers at `:714-790`; `customers.rs` from C2.
- Write: in `receive`, for each newly stored row: look the contact up; none, insert the customer
  (`first_contact`) and the contact; found, set `last_seen`. Same transaction. Skip a row with an empty customer.
- Tests: `a_first_message_makes_a_customer`; `a_second_bot_s_number_reaches_the_same_customer`;
  `a_repeated_delivery_makes_nothing_new`; `an_imported_customer_is_found_not_doubled`;
  `a_delivery_that_fails_leaves_no_customer_and_no_message`; the query-plan and scaling tests of section 9.
- Catches: a message stored without its customer; a duplicate per bot; a slow webhook as the table grows.
- Gate: `cargo test -p ns-memory-sqlite`, `cargo test -p ns-channel-http` (its wire tests use a fake inbox and
  must pass unchanged), then verify. No existing test changes.

### C4 (new `crates/customers`, root files): reading a list
Start here:
- Read: `crates/provenance/Cargo.toml` (the model of a pure crate), root `Cargo.toml:1-40`,
  `scripts/check-deps.mjs:15-70`.
- Write: the crate (`[lints] workspace = true` in its first commit), `parse(text, &ImportOptions) ->
  Result<ImportPlan, ImportError>` as steps 1 to 3 of section 7; the member and `csv` in the root `Cargo.toml`;
  the `check-deps` rule (core only, no runtime, no I/O).
- Tests: one per separator; `a_byte_order_mark_is_skipped`; `czech_and_english_headers_are_both_read`;
  `a_file_without_a_phone_column_is_refused`; `an_unknown_column_is_reported_and_dropped`;
  `the_second_row_with_a_number_is_rejected_and_names_the_first`; `a_quoted_cell_may_hold_the_separator`;
  `every_rejected_row_carries_its_row_number_and_reason`; `text_that_is_not_utf8_is_refused_with_advice`;
  the 100,000-row scaling test.
- Catches: Czech Excel's `;` files read as one column; a bad row that stops the whole file.
- Gate: `cargo test -p ns-customers`, `node scripts/check-deps.mjs`, then verify.

### C5 (`app`): the commands
Start here:
- Read: `cli.rs:142-215` (`run_oneshot`, how `dump` opens the store), `main.rs:60-130`, the `[store]` section of
  `config.rs` (search `struct StoreConfig`).
- Write: new `src/customers.rs`: `import <file> [--apply] [--on-existing ..] [--country ..]`, `add`, `list`,
  `show`; `[customers] default_country`. Argument parsing and printing only.
- Tests: `a_dry_run_writes_nothing_and_says_what_it_would_do`; `applying_twice_reports_every_row_unchanged`;
  `rejected_rows_go_to_a_file_beside_the_input`; `a_message_is_stored_between_two_batches` (a second connection
  writes to the inbox while an import of 2,000 rows runs); `an_import_is_recorded_with_its_counts`.
- Catches: a dry run that writes; an import that blocks the webhook.
- Gate: `cargo test -p ns-app customers`, then verify.

### C6a (`crates/memory-sqlite`): export and erase
Start here:
- Read: `lib.rs:443-458`, `:474-497`, `:523-580`, `:609-628`, `:1736-1740`; `inbox.rs:64-82`; how an event names
  an artifact (search `ArtifactId` in `crates/core/src/event.rs`).
- Write: new `src/erase.rs` (`impl PersonalData`), the `events_fts` delete trigger in `ensure_events_fts`.
- Tests: `an_erased_customer_leaves_no_row_in_any_table` (checked against the schema, so a table added later is
  not forgotten); `another_customer_s_chain_still_verifies`; `an_erased_word_is_not_found_by_search`;
  `erase_is_refused_while_a_message_waits`; `erasing_twice_is_harmless`; `an_erase_that_fails_removes_nothing`;
  `a_removed_bot_s_conversation_is_erased_too`; `an_export_holds_everything_erase_removes`;
  `erase_does_not_scan` (query plans).
- Catches: text left in the search index or the vectors; a conversation on a removed bot left behind.
- Gate: `cargo test -p ns-memory-sqlite`, then verify. If artifacts cannot be tied to a customer, stop and report.

### C6b (`app`): `customers export`, `customers erase`
Start here: `app/src/customers.rs` from C5. Tests: `erase_needs_yes`, `export_writes_one_json_file`,
`erase_prints_what_it_cannot_reach`. Gate as C5.

### C7 (`app`): the page's routes
Start here:
- Read: `admin/mod.rs:86-142` and `:192-242`, the handler `add_bot` as the model, the test helper `request`.
- Write: new `admin/customers.rs`: `GET /api/customers`, `GET /api/customers/<id>`, `POST /api/customers`,
  `POST /api/customers/<id>`, `POST /api/customers/<id>/consent`, `/link`, `/merge`,
  `POST /api/customers/import?apply=0|1`. `Admin` gains the store, opened on first use. The module doc of
  `mod.rs` says the page now shows customers (Q9).
- Tests: `every_customer_route_needs_the_token`; `a_preview_writes_nothing`; `apply_works_the_list_out_again`;
  `a_list_over_the_size_limit_is_refused_with_the_cli_command`; `an_edit_is_saved_and_read_back`.
- Gate: `cargo test -p ns-app admin`, then verify.

### C8 (`app`): the Customers tab
Start here: `ui/index.html:35-50`, the tab switch in `ui/settings.js` (search `data-tab`), `mod.rs:63-84`
(`ASSETS` becomes 4 entries). New `ui/customers.js`: the list with search, the form, the paste box and file
picker, the preview table, a download of the rejected rows. Tests: the asset is served; the script's fixed
strings, as `settings.js` is tested. **Manual check in a browser**, recorded in this file.

### C9 (`app`): retention
Start here: the trim task in `crates/channel-http/src/pump.rs` (the model), `start_pumps` in `serve.rs`.
`[customers] retain_days`; a daily task: `stale`, then `erase` each. Tests: `a_customer_past_the_period_is_erased`,
`one_who_wrote_yesterday_is_kept`, `without_a_period_nothing_is_erased_and_serve_says_so`.

### C10 (docs, `app`): backup and notes
`ns-app backup <file>` (`VACUUM INTO`); the operator notes (where the file may live, backup, export, erase, what
erase cannot reach); the README index row; `CLAUDE.md`'s crate list gains `customers`.

## 14. Questions for the owner

| # | Question | Recommended |
|---|---|---|
| Q1 | SQLite, same file? | Yes |
| Q2 | A new crate `crates/customers` and the `csv` dependency? | Yes to both |
| Q3 | The two ports and the public types of section 8? | Yes |
| Q4 | A customer row by itself on the first WhatsApp message? Web chat too? | WhatsApp yes. Web later: its id is whatever the website puts in the token |
| Q5 | Keep facts filed by `<channel>/<subject>`, not by customer id? | Keep. No lookup on the turn path. A person linked on two channels has two sets of facts until a later plan |
| Q6 | Default country code `420`, in `[customers]`? | Yes |
| Q7 | An import meets an existing customer: fill empty fields only? | Yes |
| Q8 | XLSX files? | No. Paste from Excel, or CSV. XLSX would add `calamine` (0.40.0) |
| Q9 | A Customers tab: the admin page opens the database and shows names and numbers. It is a setup tool today (`admin/mod.rs:6-7`). And lists over 256 KiB (about 3,000 rows) go through the CLI? | Yes to both. Raising the limit is a later, separate choice |
| Q10 | An HTTP API for customers? | No |
| Q11 | Consent: two purposes, recorded, not enforced until sending exists; a list without consent columns gives "unknown"? | Yes |
| Q12 | Erase deletes whole conversations. Keep a "never add again" list of erased numbers? | Delete, yes. No list: ask a lawyer first |
| Q13 | How long is a silent customer kept? | Your call, with a lawyer. The switch is built off |
| Q14 | Encryption: BitLocker on the disk, not an encrypted database? | BitLocker |
| Q15 | `ns-app backup` in this plan (C10)? | Yes |
| Q16 | Should an imported name and language also become facts the bot reads? | Not now. It needs a decision on how much the bot trusts imported data |
| Q17 | `PRAGMA foreign_keys = ON` for every command that opens the store? | Yes |
| Q18 | The first build is C1 to C5 (the tables, first contact, the CLI import)? | Yes; then C7 and C8 |
| Q19 | Anonymous web visitors: the website mints a visitor token (no change here), or serve mints one itself (a new route)? | The website, until a site without a back end needs the chat |
| Q20 | A WhatsApp customer keyed by the BSUID, the number as a second contact (the WhatsApp plan's N14)? | **Answered 8 Dec: yes** |

## 15. Risks and cost

- **Meta may stop always sending the number.** Then the contact's subject and the session id need a second kind.
  Do C0 before C3 is merged.
- **A wrong default country** turns every national number into the wrong customer. The preview shows the
  normalised number in its own column, and the default is in the config, not in code.
- **The admin page becomes a place where personal data is shown.** It stays loopback-only with a token per run.
- **Erase is the risky step.** It deletes for good. Its schema-driven test and the export-equals-erase test are
  the guard; the artifacts question can stop it.
- **Build cost:** one small crate and one small dependency (`csv` and its two or three own dependencies).
  **Run cost:** one key lookup and one small write per incoming message. **Upkeep:** five tables, two ports.
- **Size:** 12 runs. C2 and C6a are the largest; each reads under 600 lines before its first edit.

## 16. Not verified

- Nothing was compiled or run. Test names are proposals.
- Meta: checked 8 Dec against Meta's pages (C0). Not confirmed: whether usernames are live for Czech users; the
  country exceptions (third parties only).
- Every statement about the law is a prompt for a lawyer, not advice.
- `VACUUM INTO` under WAL, `secure_delete`, and how FTS5 forgets deleted text: to be read in the SQLite docs for
  the bundled 3.54.1.
- How events name artifacts, and what the evolution ledger does when a session it names is gone.
- Whether a test pins the admin page's 256 KiB limit (the constant is at `admin/mod.rs:88`; no test was found by
  a search for the name).
- The size and time figures in sections 2 and 9 are estimates. The scaling tests replace them with measurements.
- `core/src/lib.rs`, `app/src/config.rs` and `app/src/serve.rs` were not read; the builder reads the parts named.
- That the `csv` crate handles a `;` separator and quoted line breaks as needed at 1.4.0: check its docs first.
