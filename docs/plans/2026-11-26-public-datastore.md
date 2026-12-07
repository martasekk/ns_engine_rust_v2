# Public datastore: a searchable store of each company's public information

**Date:** 2026-11-26, reworked the same day after the owner's answers, and reviewed that evening. **State:** DS-1,
DS-2, DS-3, DS-4a to DS-4c and DS-5a to DS-5c done (commits `54be3c5`, `0f9d0f7`, `61a24c5`, `7cf319a`, `45fa011`, `31ce433`, `8fc1d65`, `fad65d9`, the review fixes `cdf5844`, `d7fb907`, `c144f6b` and the fixes from DS-5c's review `d23c1b4` on `datastore`);
Meilisearch v1.58.0 runs locally and holds the shop's catalogue from the manual run of 2026-11-26 (5,156 items, not refreshed since); **DS-6 done on 2026-11-30 (`d2680c7`): the three tools, and `id` a filterable field of the products index; DS-7 done on 2026-12-01 (`1d99c61`, wiring and configuration; see its log entry); next: a review of DS-7, then DS-8 after an `init` or full sync of the live index** (see the log, 30 Nov; the fix pass on `sync/decide.rs` from DS-5a's review is in, `cdf5844`; Q12, Q13 and Q14 are taken on their recommended answers, to be confirmed by the owner; see the log). The plan was reviewed on 2026-11-26 (last log entry): its 8 must-fix
and 12 should-fix items are written into sections 2 and 4 and into DS-4 and DS-5, which are now six steps
(DS-4a to DS-4c, DS-5a to DS-5c). Q11 is answered; three of the fixes rest on answers the owner has not
confirmed (Q12 to Q14).
Q8 (external-warehouse items) was answered on 2026-11-26: every count is in `stock_availables`. The freshness
design was reworked on 2026-11-26 (section 2 and the log): cheap queries every minute, the full comparison every
30 minutes, and a shop interface that names no platform, with PrestaShop as its first implementation.
**Base:** `main` at `cbdc0ae`. **Rules:** `~/.claude/CLAUDE.md`, `~/.claude/rules/rust.md`.
**Step ids:** `DS-<n>`. **Branch for the work:** `datastore`, in its own worktree with its own target folder.
**Related:** `2026-11-26-classifier-router.md` (ends the router workaround in DS-7).

## Resume here (handoff, written 2026-11-26, updated the same day after the plan's review)

For a session that has seen none of the conversations behind this file. Read this section, then section 2, then
the step you are starting. Everything the work knows is in this file; chat history holds nothing more.

**Where things are**
- **This plan is committed on branch `datastore`** (owner's word, 2026-11-30); the untracked copy in the main
  checkout was removed then. Its row in `docs/plans/README.md` is still an uncommitted edit in the main checkout.
- **Code:** branch `datastore`, worktree `C:\Users\Acemagic\ns_engine_rust_v2-datastore`, clean after DS-6 (`d2680c7`, recorded in the next commit)
  (DS-2, DS-3, DS-4a to DS-4c, DS-5a to DS-5c and DS-6 done). Target folder `C:\Users\Acemagic\cargo-targets\datastore`. The contract is
  `docs/datastore-contract.md` on that branch. Nothing of DS-7 onwards exists.
- **Meilisearch** v1.58.0 on `127.0.0.1:7700`, holding `repasovnik_products` (5,156 items), `repasovnik_info`
  (empty) and `repasovnik_sync` since the manual run of 2026-11-26; that run's folder, with its config and the
  two Meilisearch keys, is `C:\Users\Acemagic\meilisearch\run`. It does not start with
  Windows: the folder, the start flags and the master key's file are in the log entry "Meilisearch installed".
- **Shop key:** `NS_PRESTASHOP_KEY` in the gitignored `.env` of the main checkout. GET on `products`,
  `categories`, `contacts`, `search`, `order_details`, `stock_availables`. Never print it or put it in a URL.
- **Probe scripts and exports** (throwaway, outside the repo): `C:\Users\Acemagic\meilisearch\probe`. `ps.mjs` is
  the shop helper every script uses; `o1` to `o4` are the order-line probes, `s1` to `s4` the stock probes;
  `export\` holds the full product export of about 12:00 UTC, eleven saved pages, the order-line and active-id snapshots and
  the two watch logs. DS-4's fixtures are cut from there. Order-line prices were never saved.

**Decided, not to be reopened without the owner**
- Meilisearch as its own service (D1). `MeiliClient` stays a concrete type.
- Four freshness layers with these defaults: live check, quick sync 1 minute, comparison 30 minutes, full sync
  nightly (D9, section 2).
- Quantities come from `stock_availables`, never from the product's own `quantity` field (section 2).
- The shop side is the `ShopSource` interface with PrestaShop as one implementation (DS-4). Inside that source:
  order lines every minute, the full stock listing every 5 minutes.
- One shop key for the importer and the chatbot, for now (Q10).
- Standing permissions for `crates/datastore`: public types need no per-type ask and are listed in the log
  afterwards; dependencies the workspace already has are reused, and a new one is asked for; one commit per
  step on `datastore` after its gates pass; never push.

**Next**
1. ~~DS-6~~ done 2026-11-30 (`d2680c7`, see the log). Was: first the owner's answer on how `get_product` finds an item by its id (the last log entry), then
   the three tools. DS-5a to DS-5c are done (`8fc1d65`, `fad65d9`, `d7fb907`, `c144f6b`), the manual run on the
   shop included;
   see the log. The steps are now run from the ns engine session that also carries the retrieval eval (`RQ-`).
2. Then DS-7 and DS-8 in that order, each in the `datastore`
   worktree with the gates of section 6. Before the first build, check once for a running `cargo` or `rustc`
   (two builds of other sessions were running during the review).

**Open with the owner:** from the review, each with a recommended answer that its step is written on (Q11 was
answered on 2026-11-26: an optional count), Q14 (taken as "hand-written" on 2026-11-26, to be confirmed), Q13 (what `stock_checked_at` means; before DS-5a), Q12 (where the importer reads its
configuration; before DS-5b). From before: Q2 (is 7 days right for sold items), Q3 (model provider for DS-8's
manual run), Q5 (staff list in the persona), Q6 (is this request load acceptable, and a quiet hour for the full
sync), Q7 (one price for everyone).

**Measured on one afternoon only, or not at all** (do not build on these as facts)
- Not seen: a sale outside the e-shop, a removal by hand, a cancelled order, a deleted product's stock row.
- Whether the stock row and the order line appear at the same instant.
- Why the stock listing takes 0.3 s on some calls and 4 to 10 s on others.
- Whether nested fields are searchable in Meilisearch; word forms that change the stem ("psa" for "pes").
- Webhooks: the claim that the core has none comes from the v8 docs, not from 9.2.
- That the stock row drops in the same instant as the order line appears: the 30-minute watch read the
  product's own `quantity` field, not the stock row. DS-4c reads a line's products on two runs for this reason.
- The live check's 1.5 s limit during one of the shop's slow spells: its three by-id timings were all taken in
  quiet moments. DS-5c's manual run measures it.
- How PrestaShop stores the stock rows of a product with combinations (this shop has none), and what the date
  filter does without `date=1` (every probe sent it).
- Meilisearch's documents endpoint with a filter, and how long a restamp of every item takes (DS-5a, DS-5c).

**Traps already hit**
- `https://repasovnik.cz/api/` drops the key on its redirect; only the `www` host works.
- A bad filter is answered with 500 and PHP warnings that show server paths; do not log such a body.
- A 202 from Meilisearch is not success; wait for the task and read its status.
- `date_upd` carries no zone and looks like the shop's local time (one hour ahead of UTC that day), and is `0000-00-00 00:00:00` on 158 products.
- `cargo fmt --all` fails on this PC; workspace clippy is red on `ns-core`, so gates are per crate.
- A partial update (PUT) for an id the index does not hold creates a document with only the fields sent
  (checked on v1.58.0 on 2026-11-26). Stock patches go only to ids the index holds.
- An index swap carries the settings with the documents (checked the same day): `_products_next` gets its
  settings before the swap, or every filtered search fails after it.
- The transport of DS-3 sends the key as a bearer token and reads the body as JSON before it looks at the
  status. The shop wants Basic auth and answers errors with bodies that are not JSON. DS-4a changes both.
- `date_upd` is not spread evenly: 4,699 products share one minute and 1,672 one second (a bulk edit on
  2026-06-30), and the nightly job stamped 246 in one minute. The date query of section 2 is built for this.

**Sibling work from the same day:** fixes to the flow editor, on branch `flow-editor-fixes` in the worktree
`C:\Users\Acemagic\ns_engine_rust_v2-flow-editor-fixes`, uncommitted, with its own handoff in that worktree at
`docs/plans/2026-11-26-flow-editor-fixes.md`. It shares nothing with this plan.

The chatbot answers customers on a website or WhatsApp. Today it can reach only the clock, hand-configured HTTP
endpoints and its own conversation memory, so it cannot answer "do you have X", "what does Y cost" or "who do I
talk to about Z". This plan adds a search index of each company's public information and the tools that query it.

The first shop is **repasovnik.cz**: a PrestaShop shop selling unpacked, refurbished and used goods. Its items
are mostly single pieces that sell within days and are never restocked. What was seen on its public pages on
2026-11-26: product ids near 188,000, tiles that say "Poslední kus skladem" without a number, a product code
(`A1-8366`), seven condition grades each with a 12 or 24 month warranty, an original price beside the current one,
a parameter list of about 34 label and value pairs on one product, and no link to a Heureka or other feed.

Done means: the shop's catalogue is copied into the index and kept fresh by one command, a customer question in
Czech reaches the right product through the chatbot, an item that has just sold is never offered as available
while the shop answers the live check (when it does not, the reply says how old the stock reading is and
promises nothing), and every step below is `done` with its gates green.

Out of scope, each a separate decision:
- Replacing the keyword router with a classifier (Jev): planned in `2026-11-26-classifier-router.md`. DS-7 only
  works around the router, and that workaround ends when that plan's JR-7 lands.
- Replacing `crates/llm` with a published provider crate.
- Reserving an item, taking an order, or anything else that writes to the shop.
- Changing the emitter's instructions, and making the grounding check block a reply instead of flagging it.
- Moving the importer into `graph_engine`. D2 and DS-5 are written so that this is a move, not a rewrite.

**Verified by DS-1 on 2026-11-26** (numbers in the log): the shop runs PrestaShop 9.2.0, JSON output works, the
final-price fields work in a list request and match the shop's pages, and Meilisearch found 20 of 20 trial
queries on the real catalogue. **Not verified:** whether nested fields are searchable (the contract avoids
depending on it); and what sets a sold single piece inactive (Q9; what a sale leaves behind was read from the
order lines and the stock rows, section 2).

## 1. Decisions

| # | Decision | Why |
|---|---|---|
| D1 | The store is **Meilisearch**, run as its own service; neither repo owns it. Decided by the owner on 2026-11-26 after SeekStorm was considered and set aside | Filters, typo tolerance, in-place partial updates, durable storage and scoped keys exist already; it is itself written in Rust, MIT for everything used here, but its engine is not offered as a library. SeekStorm 5.2.1, the embedded Rust candidate, was read and not trialled: by its own docs and source no field can be changed in place, an update is a delete and a re-add under a new document id, deleted space is never reclaimed, uncommitted documents are lost on a crash, and a corrupt index file panics the process. Using it would have meant writing a stock store, a server and token handling around it. Its one advantage, a Czech stemmer, is what DS-1 checks Meilisearch can do without |
| D2 | The chatbot **reads** with a search-only key; a separate **importer** writes with its own key; the master key is in neither | A leaked chatbot key cannot change or delete data. The importer can move to `graph_engine` without touching the chatbot |
| D3 | **One set of indexes per company**: `<prefix>_products`, `<prefix>_info`; keys are limited to `<prefix>_*` | Isolation by key, per-company synonyms, a company is removed by deleting its indexes. The assumption is 50 companies or fewer |
| D4 | **Talk to Meilisearch and to the shop with `reqwest`**, not vendor SDKs | A handful of endpoints each; `reqwest` is already a workspace dependency; our own transport trait keeps tests off the network |
| D5 | The first source is the **PrestaShop Webservice**, read with a GET-only key. A feed reader (Heureka XML) is not scheduled | The shop publishes no feed, and a feed carries neither exact quantities nor the parameters |
| D6 | The model never writes a filter string or picks an index. Tools take typed arguments; the engine builds the request | A model-written filter is an injection surface and a source of malformed queries |
| D7 | Tool output is **text of at most 1,100 characters**; longer detail goes to an artifact | The prompt clips a tool result at 1,200 characters (`crates/engine/src/trace.rs:316`); a result cut mid-hit would be read as complete |
| D8 | Money is an integer in minor units with a currency code | `rust.md`: quantities are newtypes; no float prices |
| D9 | **Freshness has four layers**: a full sync nightly, a **comparison** of the whole active list every 30 minutes, a **quick sync** every minute that asks the shop only for what changed, and a **live stock check** of the items the chatbot is about to show. Reworked 2026-11-26: before, the whole active list was read every 3 minutes | Single pieces sell at any moment. The index finds candidates; only the shop knows whether one is still there. The whole list costs the shop 5 to 56 s a time and the change queries about 0.1 s each. The layers and the importer are the same for every shop; how a shop answers is its source's business (DS-4). Section 2 has the detail |
| D10 | A sold or disabled item **stays in the index, marked `sold_out`**, hidden from ordinary results, for `keep_sold_days` days: a setting in the company's `[datastore]` config, default 7, 0 removes at once | "Do you still have the ThinkPad from yesterday?" deserves "it sold, here are similar ones", not "I cannot find it". One setting, read by the importer, which is what deletes; the chatbot shows whatever sold items the index still holds, so the two cannot disagree |
| D11 | Results state the quantity and when it was checked; the chatbot **never promises** an item | A quantity of 1 can be in someone's basket. The shop lowers the stock row when an order is placed, not before (section 2) |

Sizes. Measured by DS-1 for repasovnik.cz: 5,180 items on offer out of 30,221 products, 3,255 of them single
pieces, 29 new listings in 19 minutes of a working day. Still assumed: items on offer per shop <= 50,000; items
sold per day <= 2,000 (seen: 11 order lines in two midday hours); companies per process <= 50; hits returned <= 8;
a quick sync every minute and a comparison every 30 minutes.

## 2. One-off items: how freshness works

What the shop gives (measured by DS-1 on 2026-11-26; PrestaShop 9.2.0):
- The key reads `products`, `categories`, `contacts`, `search` and, since the owner added it on 2026-11-26,
  `order_details` and `stock_availables`, GET only. It does not read `orders`, `order_states`, `order_histories`,
  `manufacturers`, `product_features`, `product_feature_values` or `languages`. Nothing below needs them.
- **The quantity is the product's row in `stock_availables`**, one row per product (no product here has
  combinations). It is the number the shop's page shows: 11 of 11 saved pages, own stock and external
  warehouse alike. It can be filtered on: `stock_availables?filter[quantity]=>[0]` lists every product with
  stock, about 6,250 rows and 370 KB. Its cost is uneven: 0.2 to 0.8 s on about half the calls and 4 to 10 s on
  the rest, with no pattern seen in thirteen calls.
  By product id (`filter[id_product]`): 77 ms for eleven. All 30,267 rows without a filter: 58 s, not used.
- **The product's own `quantity` field is not used.** It is an older copy: it stays where it was when an order
  lowers the stock row (21 of 21 products ordered that day), and it is 0 for every external-warehouse item.
- **External-warehouse items** (656 of 5,180 active; every reference starts with `EXT`; all the iPhones and most
  notebooks) are ordinary products as far as stock goes: all 656 have a stock row above zero, and 4 of 4 match
  the page ("Skladem: 2 ks" to "5 ks"). Each carries the shop's own sentence in its text (656 of 656, and no
  other product does): "Tento produkt máme na našem externím skladu, proto prosíme o úhradu předem. Po přijetí
  platby ho obvykle doručíme do 3–5 pracovních dnů." The importer needs no rule for them.
- No active own-stock item has quantity 0, and 24,000 of the 25,000 inactive products have quantity 0: an item
  that sells out ends up inactive, not active with zero.
- **What a sale looks like** (read from the order lines and the stock rows on 2026-11-26): the stock row drops
  by the pieces ordered, at once. A single piece is also set inactive; its `date_upd` does not move. All 9
  products that left the offer between 11:42 and 13:41 UTC look like this, and each has an order line; the one
  product DS-1 saw go inactive was one of them. An item with several pieces stays active with one piece fewer.
  The newest order line's product already had its lowered stock row when read. In a 30-minute watch, two single pieces were already inactive at the first read after their order line
  appeared, at most 15 s later: the shop switches the item off with the order, not in a later job.
- So `date_upd` does not reveal a sale. The stock row does, and so does a new **order line**: `order_details` has ids that
  only grow, and "every line after the last id I saw" answers in 0.1 s. It sees only sales made through the
  e-shop; an item taken off by hand, sold another way or deleted is found only by comparing the set of active ids.
- `date_upd` does move on edits (17 in two hours), when a prepared listing is switched on (all 29 new listings
  of those two hours, in one batch) and on a nightly job at 04:30 that touches about 720 products.
  "Products changed since [time]" answered in 155 ms.
- A deleted product disappears from every list; only comparing id sets reveals it.
- The core has no webhooks (v8 docs; not re-checked for 9.2). A small module on the `actionUpdateQuantity` hook
  could push changes; not scheduled.

The layers are the same for every shop. The importer puts four questions to a source through the `ShopSource`
interface (DS-4a): everything on offer, in full (asked a page at a time, or by id); the ids on offer with their
stock; what changed since a cursor that only the source understands; and the stock of some ids right now. A
source that cannot answer one of the last two says so, and the importer leans on the layers that remain. Under
each layer, "PrestaShop:" is how this shop's source answers; nothing outside the source knows about `date_upd`,
order lines or stock rows.

The four layers:

1. **Full sync**, nightly and on demand. Every product on offer, with its category path, brand, parameters,
   price and quantity, goes into `<prefix>_products_next`, which gets its settings first and is then swapped in.
   - The export is checked against one listing of the ids on offer, taken after its last page: an id exported
     twice is written once, an id on offer that the export missed is fetched by id, and an exported id that is
     no longer on offer is not written as on offer.
   - Sold items still inside `keep_sold_days` are carried over. An item the old index had on offer that the
     shop no longer offers is carried over as `sold_out`, not dropped (D10).
   - Where the export and a carried-over record name the same id, the export wins.
   - A stored cursor is left alone. On the first full sync, with none stored, a starting cursor is taken before
     the export and stored after the swap, so the first quick sync re-reads whatever changed during the export.
   This repairs anything the other layers missed. The merge is a pure function (DS-5a).
   PrestaShop: the quantity of each page's products is read from their stock rows by id, right after the page.
2. **Comparison**, every 30 minutes by default (Q6: this is the request that costs the shop). The importer asks
   the source for the complete set of ids on offer with their stock. An item the index has on offer that is
   missing from it has left the offer: it becomes `sold_out` with `gone_at` set. A changed quantity is written.
   An id the index does not have, or has as sold, is fetched in full and put on offer; an id the last full sync
   skipped as unmappable is not fetched again until the next full sync. A comparison that would mark more than
   half of the items on offer sold is refused whole, like the swap guard (`--force` overrides). This is the net
   under the quick sync, and it is meant to see what no change query reports: a removal by hand, a deletion, a
   cancelled order's item coming back (none of the three was observed; see the handoff).
   PrestaShop: the ids of the active products in one request (`filter[active]=[1]`, 5,185 rows; measured on one
   afternoon: 5 s, 37 s and 41 s), not in offset pages: a sale that shifts the rows between two pages can hide
   an active id, and that item would be marked sold for 30 minutes. Joined with the stock rows above zero: an
   active product without a stock row above zero is not on offer, and neither is a stock row without an active
   product.
3. **Quick sync**, every minute by default. The importer hands the source the cursor it stored last time and gets
   back five things: products to write whole (new and edited ones), products the source had to skip and why,
   ids that have left the offer, a **stock view**, and a new cursor.
   - A stock view is *partial* or *complete*. A partial view touches only the ids it names. A complete view lists
     every id with stock, so an item the index has on offer that is missing from it becomes `sold_out`.
   - A stock view never puts an item on offer; only a product record or the comparison does.
   - Within one answer the order is: the products are written, then the ids gone are marked, then the stock
     view is applied. The view was read last, so where a product record and the view disagree, the view wins.
   - A stock patch goes only to an id the index holds. An id the index has never held produces no write: a
     patch would create a document with nothing but stock fields in it.
   - A complete view that would mark more than half of the items on offer sold is refused. The rest of the
     answer is applied, the refusal is logged, and the cursor still moves: the next complete view comes by
     itself.
   - Every complete view and every comparison restamps `stock_checked_at` on each item it confirms, so the
     field means what the contract says even for an item whose quantity never changes (Q13).
   - The importer stores the new cursor after its index writes have succeeded and never looks inside it. A
     cursor the source refuses is logged and dropped, and the source is asked again with none.
   - A source that cannot say what changed answers "not supported"; that shop is kept fresh by the comparison
     alone, on a shorter interval.
   Stock changes are partial updates: only the id and the changed fields are sent. The quick sync also deletes
   items whose `gone_at` is older than `keep_sold_days`.
   PrestaShop, on each call:
   - **Edits and new listings**, in two requests, so that full records are read only when something changed.
     First a light listing, `products?display=[id,date_upd,active]&filter[date_upd]=>[from]&date=1`: about
     0.15 s and usually empty. Then the full records, by id, of the rows that are new. An active one is written
     whole; one that is no longer active has left the offer.
     - The cursor holds the **mark**: the highest `date_upd` handled, as the shop wrote it, so neither the
       importer's clock nor its time zone enters.
     - A write can land late, or in the mark's own second after it was read. So after a run that found
       something, `from` is one minute before the mark, and the rows up to the mark are compared, second by
       second, with a count and a digest of their ids kept in the cursor (at most 60 entries). Only a second
       whose count or digest differs is read again. A run that finds nothing new and nothing different
       **settles** the window, and from then on `from` is the mark itself until something new appears.
     - At most 500 full records are read per call, oldest first. The mark moves to the last second read
       completely, and a second that holds more than the call's allowance is continued by id on the next call.
       This is for a bulk edit: 4,699 products share one minute and 1,672 one second in the export.
     - Why not "from one minute before the mark" on every run, as this plan said before its review: the mark
       stands still until the next edit, so every run would read again every full record of that minute, which
       is up to 246 a minute after the nightly job and thousands after a bulk edit, at 31 s per 500.
     - Products dated `0000-00-00` are never returned here; the comparison covers them. "One minute before" is
       a small function on the shop's own text (the workspace has no date crate), tested across midnight, a
       month's end and 29 February.
   - **Order lines** after the last line id seen (`order_details?filter[id]=>[n]&display=[id,product_id,product_quantity]`;
     81 to 174 ms, `[]` when there is none). A line is only a pointer: the source reads the `active` flag and
     the stock row of the products it names, by id, and reports those as a partial view. It reads them on the
     run that first sees the line and once more on the next run, because it was never measured that the stock
     row drops in the same instant as the line appears. Nothing is inferred from the line and no other field of
     it is requested or stored. This needs `order_details` on the key and is a setting of this source, off by
     default and on for repasovnik.cz. A cursor more than 500 lines behind (the importer was stopped for long)
     does not walk them: the source moves to the newest line and returns a complete view.
   - **Every 5 minutes** (a setting of this source), the listing of all stock rows above zero, reported as a
     complete view. It is meant to see what order lines cannot: a sale by another route, and a count changed by
     hand or by the external warehouse. It caught the one sale of its eight-minute watch in the same minute as
     the order line did. It is not asked every minute because its cost is uneven: 0.3 to 0.8 s on 4 of 8 runs a
     minute apart, 4.2 to 9.8 s on the other 4. When the listing fails or runs out of time, the call still
     returns the rest with a partial view, and the listing is tried again on the next call.
   The PrestaShop cursor holds the mark with its window, the last line id, the products of the last run's lines
   and the time of the last complete view. With no cursor the source takes the shop's highest `date_upd` as its
   mark and the newest line id, reads no product, and returns a complete view. The highest `date_upd` is the
   newest row of "changed since" a bound one day before the importer's clock in UTC (then 7, then 60 days):
   sorting every product by date got no answer in two minutes (DS-4c's log entry).
   The cursor and the times of the last runs are one document in `<prefix>_sync`. It is the importer's own and
   not part of the contract.
4. **Live check**, at answer time. Before a search result or a product's detail is returned, the tool asks the
   shop for the `active` flag and the stock row of those ids, at most eight, in two requests sent together with a
   1.5 s limit (`products?filter[id]=[a|b|…]&display=[id,active]`: 88 and 165 ms measured;
   `stock_availables?filter[id_product]=[a|b|…]&display=[id_product,id_product_attribute,quantity]`: 77 ms
   measured without the attribute, which DS-4b's `StockRows` requires). An item found inactive,
   missing, or at zero is shown as sold. If the shop does not answer in time, the
   result says how old the index's stock is.

What a customer sees: an item that sold four minutes ago is reported as sold, not offered. It is out of the
search results about a minute after the shop takes it off when the source reads order lines, and within about
five minutes when it does not. An item that sold last week is unknown to the chatbot; "one piece left" is said
as exactly that.

## 3. Where it touches the engine (read before DS-6 and DS-7)

- Tools are registered in `build_tools` (`app/src/factory.rs:678`). A tool implements `nscore::Tool`
  (`crates/core/src/traits.rs:22`) and returns `ToolOutput { summary, artifact, trust }`.
- A credential is named by environment variable, never written in config: precedent `[pointer] token_env`
  (`app/src/config.rs:474-494`) and its startup error (`app/src/factory.rs:696`).
- **The router hides tools from ordinary questions.** With `[router] enabled = true`, a message with no cue word is
  routed to the Chat tier (`crates/engine/src/router.rs:298-302`), and the Chat tier carries no registered tools
  (`crates/core/src/router.rs:73`). "Máte červené boty?" has no cue, so the search tool would never be offered.
- `components-std/src/transport.rs` has unformatted hunks that the rules-rebuild plan settles in RR-G0. This plan
  does not touch that file: the new crate has its own transport.
- RR-12 (rules rebuild) will change how an `ActionSpec` is built. DS-6 adds three spec sites; whichever lands
  second adapts.

## 4. The contract (version 1)

This is what the chatbot, the importer and later `graph_engine` share. It is in `docs/datastore-contract.md` on
the `datastore` branch (DS-2, done) and changes only by adding optional fields; a breaking change gets new index
names. It names no shop platform and no search engine: PrestaShop is one way of filling it.
As committed in DS-2, that file describes the documents only; the index settings and the keys below are added
to it in DS-5b.

`<prefix>_products`, primary key `id`:

| Field | Type | Notes |
|---|---|---|
| `v` | integer | contract version, `1` |
| `id` | string | `[A-Za-z0-9_-]{1,511}`; the shop's product id |
| `reference` | string or null | the shop's own product code, e.g. `A1-8366` |
| `name` | string | <= 200 characters |
| `description` | string | plain text, HTML removed, <= 4,000 characters; may be empty |
| `price_minor` | integer | current price with VAT in minor units (haléře) |
| `price_original_minor` | integer or null | the struck-through price, when the shop shows one |
| `currency` | string | ISO 4217, e.g. `CZK` |
| `availability` | string | `in_stock`, `on_order`, `sold_out` or `unknown` |
| `quantity` | integer or null | pieces left; null when the source gives no number |
| `gone_at` | integer or null | Unix seconds when it became `sold_out`; null while on offer |
| `condition` | string or null | the shop's own grade name, e.g. `Rozbalené` |
| `warranty_months` | integer or null | |
| `category` | array of strings | the category path, outermost first |
| `manufacturer` | string or null | the brand |
| `features` | object, string to string | parameters as the shop names them; <= 80 entries, values <= 200 characters |
| `features_text` | string | the same parameters as one line of text, for searching |
| `url` | string | the product page |
| `updated_at` | integer | Unix seconds of the write |
| `stock_checked_at` | integer | Unix seconds when the quantity was last read from the shop |

`<prefix>_info`, primary key `id`: `v`, `id`, `kind` (`faq`, `policy`, `page`, `person`), `title`, `text`
(<= 8,000 characters), `url` (or null), `updated_at`.

Index settings (set by `init`): products search `name`, `reference`, `manufacturer`, `category`, `features_text`,
`description` in that order; filter on `price_minor`, `availability`, `category`, `manufacturer`, `condition`,
`gone_at`, `id` (DS-6); sort on `price_minor`. Info searches `title`, `text`; filters on `kind`. Typo tolerance stays at the
defaults.

Keys: the search key has action `search` on `<prefix>_products` and `<prefix>_info` only, so it reads neither
`<prefix>_sync` nor `<prefix>_products_next`. The import key has document, index, settings, swap and task
actions on `<prefix>_*`. Both are created by `init`, which writes their values into the gitignored `.env` and
prints only the variables' names (DS-5b). The shop key is GET-only on `products`, `categories`, `contacts`, `search`, `order_details` and
`stock_availables`; the importer uses all but `contacts` and `search`, and the chatbot's live check uses
`products` and `stock_availables`.
Order lines are not public information; the owner chose one key for both for now (Q10). The live check has its
own `key_env`, so a second key limited to `products` and `stock_availables` can be given to the chatbot later without a code change.

How repasovnik.cz fills the contract (DS-1; this is what the PrestaShop source of DS-4 implements, and none of
it is known outside that source):
- `price_minor` is `final_price` with tax, rounded to whole crowns, times 100: the API returns `41.37`, the page
  shows 41 Kč. `price_original_minor` is `price_without_reduction` with tax, when it is higher. 11 of 11 products
  compared matched the page on both.
- `url` is `https://www.repasovnik.cz/<link_rewrite of the default category>/<id>-<link_rewrite>.html`, with
  `-<ean13>` before `.html` when the product has an EAN. 11 of 11 matched the page's canonical address.
- `condition` comes from the product's `condition` field, which this shop has extended to eight values: `new`,
  `open_box`, `new_damaged_box`, `new_with_defects`, `showroom_product`, `refurbished`, `used`, `damaged`. The
  contract wants the shop's own grade name ("A - ROZBALENÉ"), so the company's config maps value to name.
- `warranty_months` is read from "Záruka N měsíců" in the text (found on 3,941 of 5,180). It follows the
  condition almost without exception (24 for `new`, `open_box`, `new_damaged_box`; 12 for the other five), so
  the same config map supplies it where the text has none.
- `features` come from the two-column table inside the description's HTML (651 products, median 0, at most 55
  rows, 402 distinct labels). 3,307 products also carry `product_features` ids, which the shop's pages do not
  show and the key cannot name; they are ignored.
- `manufacturer` is `manufacturer_name`, which is a string, `false` (21 products) or an object (2); anything but
  a non-empty string is null. `category` is the path from the default category upwards, without the two root
  levels; 5 active products have no default category and are skipped.
- `description` is the description without its table and HTML: median 1,300 characters, at most 4,800 before the
  cap. Text fields arrive as plain strings, so the shop has one language.
- `quantity` is the product's stock row, never the product's own `quantity` field. `availability` is `in_stock`
  when the product is active and the row is above zero. External-warehouse items follow the same rule; their
  advance-payment and delivery sentence stays in `description`, where the shop put it.

## 5. Approvals

| # | Item | State |
|---|---|---|
| 1 | New workspace member `crates/datastore` (package `ns-datastore`, library `nsdatastore`, binary `ns-datastore`) | **Approved 2026-11-26** |
| 2 | New dependency `quick-xml` 0.42.0 (MIT) | **Approved 2026-11-26.** Added only if the shop cannot serve JSON (decided in DS-1) |
| 3 | New public items: `Product`, `InfoDoc`, `Availability`, `ProductId`, `Money`, `DatastoreError`, `Currency`, `Quantity`, `UnixSeconds`, `InfoKind`, `InfoId`, `SearchTransport` (trait), `MeiliClient`, `ShopSource` (trait), `PrestaShopSource`, `StockCheck` (trait), `SearchProductsTool`, `GetProductTool`, `SearchInfoTool`, and a `[datastore]` config section | **Approved 2026-11-26** |
| 4 | Downloading the Meilisearch v1.58.0 Windows binary (337 MB, SHA-256 `9199197db4a260ca079296de89364a1e2e725703dcefc44340c36f62d3bcf8fe` from the release page) to `C:\Users\Acemagic\meilisearch` and running it on `127.0.0.1:7700` | **Approved and done 2026-11-26** (see the log) |
| 5 | A GET-only PrestaShop Webservice key for repasovnik.cz, placed in the gitignored `.env` as `NS_PRESTASHOP_KEY`, never in chat or in a tracked file | **Done 2026-11-26.** In `C:\Users\Acemagic\ns_engine_rust_v2\.env`; reads `products`, `categories`, `contacts`, `search`, and `order_details` and `stock_availables` since later that day |

## 6. Steps

Gates for every step that changes Rust (slot dir under `cargo-targets\`, at most two builds at once):
`cargo fmt -p <crate> -- --check`; `cargo clippy -p <crate> --all-targets --target-dir <slot> -j 8 -- -D warnings`;
`cargo test -p <crate> --target-dir <slot> -j 8`. Workspace clippy is known red on `ns-core` until rules-rebuild
RR-0b, so gates here are per crate. A step is `done` when its gates' output is pasted into this file's log.

### DS-0. Prerequisites (owner)
Approvals 4 and 5.

### DS-1. Probe the shop and test Czech search (no Rust) (done 2026-11-26, results in the log)
Depends on: DS-0. A throwaway Node script, not committed; the key is read from the environment and never printed;
exports stay outside the repo. Requests are paged at 500 with a pause between pages: it is a live shop.
Part A, the shop:
- PrestaShop version; whether `output_format=JSON` works; whether the final price fields work in a list request.
- Counts: all products, active ones, ones with stock. How long the full export and the in-stock request take.
- What a sold item looks like afterwards: quantity 0 and still active, deactivated, or deleted.
- Where the condition grade, the warranty and the original price live (a feature, a field, or a module's table).
- For 10 products, the price, the URL and the quantity computed from the API against the shop's own page.
- Whether a product's `date_upd` moves when it sells (compare two exports around an observed sale).
Part B, search: load the export into a scratch index. Run 20 queries a customer would ask, written before looking
at results, five in each group: the exact product name or model; a word form that differs from the listing
("sluchátek" for "sluchátka"); a term that appears only in the parameters or the description; a typo or missing
diacritics. Record per query whether the expected product is in the top five, plus the service's memory, the
index's size on disk, indexing time, search latency, and how long a partial quantity update takes to be searchable.
Acceptance: Part A's answers are written into this file and sections 2 and 4 are corrected where the shop differs.
Part B: at least 16 of 20 found, and at least 3 of 5 in the word-form group. Below that, stop and ask: DS-9
(hybrid search) or a different engine.

### DS-2. Crate skeleton and contract types (done 2026-11-26, `54be3c5`)
Depends on: approvals 1 and 3. Files: `Cargo.toml` (member), `crates/datastore/{Cargo.toml,src/lib.rs,src/contract.rs}`,
`docs/datastore-contract.md`.
`ProductId::parse` rejects anything outside the allowed characters; `Money` holds minor units and `Currency` is
its own type; `Availability` is an enum; `Product` is built by `TryFrom<ProductFields>`, which enforces the
length caps and that `gone_at` is set exactly when the availability is `sold_out`. `ProductFields` is visible
inside the crate only, so a shop source lives in this crate. One typed `DatastoreError` for the crate.
Acceptance: a golden JSON test per document type (the exact bytes section 4 describes); parsing and constructor
tests including every rejected case.

### DS-3. Meilisearch client (done 2026-11-26, `0f9d0f7`)
Depends on: DS-2, approval 4 (for its live test only). Files: `crates/datastore/src/{meili.rs,transport.rs}`.
`SearchTransport` (one method: method, path, bearer, body in; status and JSON out), a `reqwest` implementation and
a scripted one for tests. `MeiliClient`: `health`, `search`, `create_index`, `update_settings`, `add_documents`
(batches of 1,000), `update_stock` (partial), `delete_by_filter`, `swap_indexes`, `delete_index`, `wait_task`, `wait_all`.
Timeouts: 3 s for search, 30 s for the rest.
Errors map to `Auth` (401/403), `MissingIndex` (404), `Unavailable` (network, timeout, 5xx), `Rejected` (other 4xx).
Acceptance: request-shape tests against the scripted transport for every call; error-mapping tests; one `#[ignore]`
test against a live local service.

### DS-4. The shop interface and its first source: PrestaShop (three steps since the review of 2026-11-26)
The review found the step too large for one commit and its interface under-specified. It is now DS-4a (the
interface, and what the transport lacks), DS-4b (PrestaShop's mapping, no network) and DS-4c (PrestaShop's
requests and cursor). A source lives in this crate: `ProductFields` is not public.

### DS-4a. The shop interface (done 2026-11-26, `61a24c5`)
Depends on: DS-2, DS-3. Files: `crates/datastore/src/{shop/mod.rs,shop/memory.rs,transport.rs,error.rs,contract.rs,meili.rs,lib.rs}`.
**The interface** (`shop/mod.rs`) names no platform. It speaks in contract types and in these of its own:
- `Stock`: `Available(Option<Quantity>)` or `Gone`. `Available(None)` is "can be had, the source gives no
  count" (Q11; the contract already allows a null quantity).
- `StockLevel { id, stock }`. `StockLevel::new` turns a count of zero into `Gone`, so no level says "available,
  zero pieces".
- `StockView`: `Partial(Vec<StockLevel>)` or `Complete(Vec<StockLevel>)`. In a complete view an id that is not
  listed is gone.
- `PageToken` and `SourceCursor`: opaque strings of at most 200 and 8,000 characters, written and read only by
  the source that made them.
- `Skipped { id: Option<ProductId>, reason: SkipReason }`, where `SkipReason` is an enum (`NoCategory`,
  `Invalid { field }`, `Unreadable`), so that a sync can count its skips by reason.
- `ProductPage { products, skipped, next: Option<PageToken> }`.
- `Changes { products, skipped, gone: Vec<ProductId>, stock: StockView, cursor: SourceCursor }`.

```rust
#[async_trait]
pub trait StockCheck: Send + Sync {
    /// One entry per id asked, in the order asked. An id the shop does not know is `Gone`.
    async fn stock_for(&self, ids: &[ProductId]) -> Result<Vec<StockLevel>, DatastoreError>;
}

#[async_trait]
pub trait ShopSource: StockCheck {
    /// Everything on offer, in full, for the full sync. `None` asks for the first page, and a
    /// `next` of `None` says this was the last. The source chooses the page size.
    async fn products_page(
        &self,
        after: Option<&PageToken>,
        now: UnixSeconds,
    ) -> Result<ProductPage, DatastoreError>;
    /// Full records by id. An id that is not on offer is absent from the answer; `next` is `None`.
    async fn products(&self, ids: &[ProductId], now: UnixSeconds) -> Result<ProductPage, DatastoreError>;
    /// The complete set of ids on offer with their stock, for the comparison. Every entry is `Available`.
    async fn on_offer(&self) -> Result<Vec<StockLevel>, DatastoreError>;
    /// What changed since the cursor, for the quick sync. `None` asks for a starting cursor.
    async fn changes(
        &self,
        cursor: Option<&SourceCursor>,
        now: UnixSeconds,
    ) -> Result<Changes, DatastoreError>;
}
```
- `now` is the importer's clock, handed in. It stamps `updated_at` and `stock_checked_at`, and it is what makes
  "none taken for 5 minutes" testable. No source reads a clock.
- A source fills a product's stock fields itself. A product that is not on offer is absent, not skipped.
- Dropping repeated ids and checking pages against `on_offer()` is the importer's job (DS-5a), not a source's:
  a source is called a page at a time and keeps no state between calls.
- A source that cannot answer `changes` or `stock_for` returns `DatastoreError::NotSupported`.

A second shop platform is a second implementation of these five methods and one more value of `kind` in the
configuration. The importer, the diffs, the contract and the tools do not change. A source that can only be
read whole, such as a feed file, implements `products_page`, `products` and `on_offer`, reports
`Available(None)` where it has no count, and answers "not supported" to `changes` and `stock_for`; the tools
then say how old the stock reading is.

**What the committed code lacks for this** (found by the review, each checked in the code at `0f9d0f7`):
- `error.rs`: four variants, `NotSupported { what }`, `BadCursor`, `ShopAuth { code }` and
  `ShopUnavailable { reason }`. The existing texts all say "the datastore".
- `transport.rs`: a request gains an auth scheme, `Bearer` as today or `Basic` with the key as the user name
  and an empty password, which is what the shop takes (`reqwest` builds it; no new dependency). An answer with
  a status outside 2xx whose body is not JSON is returned with a null body instead of failing as `BadBody`: the
  shop's error bodies are not JSON, and they are never logged. `ReqwestTransport` gains a constructor that
  follows no redirect and sends a `User-Agent` (`ns-datastore/<version>`), so a 3xx comes back as its status;
  the PrestaShop source turns it into `ShopUnavailable`, saying which host to use (DS-4c).
- `contract.rs`: `StockPatch` gains two constructors: `available(id, checked_at)`, which writes `in_stock` with
  a null quantity, and `checked(id, at)`, which writes `stock_checked_at` alone (Q13).
- These touch files and test call sites that DS-2 and DS-3 committed. No existing assertion is loosened; if one
  stands in the way, stop and ask.

**The in-memory source** (`shop/memory.rs`, `MemorySource`): a `ShopSource` over a list of products held in
memory, with no platform behind it. It is what DS-5's tests drive the importer with.

Acceptance: constructor and length-cap tests for the new types; a zero count becomes `Gone`; the in-memory
source answers all five methods, pages with a token, and can be told to answer "not supported"; transport tests
for the Basic scheme, the null body on a non-JSON error, and the 3xx; golden JSON for the two new patches; every
test of DS-2 and DS-3 still passes with what it asserts unchanged.

### DS-4b. PrestaShop: from the shop's records to the contract (no network) (done 2026-11-26, `7cf319a`)
Depends on: DS-4a. Files: `crates/datastore/src/shop/prestashop/{mod.rs,map.rs,text.rs}`, `tests/fixtures/prestashop/*`.
Pure functions from a product record, the category paths, the product's stock row and the source's settings to
a `Product` or a `Skipped`. Section 4 ("How repasovnik.cz fills the contract") is the specification. Added here:
- **Settings of this source** (they become `[datastore.source]`, DS-5b): `url` (the `www` host), `key_env`,
  `currency`, `page_url` (the address the product pages hang from), `conditions` (the shop's condition value to
  its grade name and warranty months), `order_lines`, `stock_list_every`.
- **Price:** the fields arrive as text with six decimals. They are parsed digit by digit, never through a
  float, and rounded half up to whole crowns. Half up is PrestaShop's default and is not yet checked here: 190
  of 5,180 prices end in exactly half a crown and none of the 11 compared pages was one, so this step compares
  one such product with its public page.
- **Warranty:** "Záruka N měsíců" is looked for in `description_short` (found there on 1,735 products), then in
  `description` (3,299), and otherwise taken from the condition's setting.
- **Text** (`text.rs`), written by hand, as DS-1's script did it with regular expressions; the workspace has
  neither an HTML parser nor a regex crate (Q14). `<style>` and `<script>` are dropped with their content; every
  other tag becomes a space; numeric entities and the named ones seen in the export are decoded, and an unknown
  one becomes a space; control characters go; white space is collapsed; the caps are applied on a character
  boundary. Parameters are the rows `<tr><th>label</th><td>value</td></tr>` of the description's tables, and
  the description is the text without its tables. Markup the scanner cannot follow costs a product its
  parameters, never the product.
- **Stock:** the quantity is the stock row, never the product's own field. A row below zero reads as zero (26
  rows are). A row whose `id_product_attribute` is not 0 is ignored (this shop has none, so that is untested
  against a real shop). Active with a row above zero is `in_stock`; anything else is not on offer.
- A product that fails validation is skipped with its reason; one bad product never aborts a sync. A
  `date_upd` of `0000-00-00 00:00:00` (158 products) fails nothing.

Fixtures are cut from DS-1's export, with nothing private in them: a full record carries `wholesale_price` (set
on 13 products), which is removed from every fixture and never requested.
**As built** (where the code says more than the text above; the log has the rest): a product is mapped to
`Ok(Some(Product))`, `Ok(None)` when it is not on offer (decided first, so a broken inactive record is absent,
not skipped) or `Err(Skipped)`; a missing or mistyped field is `Unreadable`, a contract refusal `Invalid` with
its field; the name is capped instead of refused; the original price is compared after rounding; an unknown
condition value gives no condition and no skip; the warranty sentence is also read as "zárukou N" and
"Záruka: N"; of two parameter rows with one label the first is kept; a default category at a root level gives
an empty path (its address was checked against the page); a stock row without `id_product_attribute` fails the
whole listing, because a row that cannot be read could be the one that says an item is still there.

Acceptance: fixture tests for the price (with a half-crown case), the original price, the URL with and without
an EAN, the category path, the parameters, the condition, the warranty from each of its three places, the brand
as a string, as `false` and as an object, a product with no default category (skipped as `NoCategory`), a
product missing a required field, an external-warehouse product mapping like any other, the product's own
`quantity` field disagreeing with its stock row, a negative row, a row for a combination; text tests for
entities, nested tags, a table that is never closed, and a cap that falls inside a multi-byte character.

### DS-4c. PrestaShop: the requests and the cursor (done 2026-11-26, `45fa011` and `31ce433`)
Depends on: DS-4b. Files: `crates/datastore/src/shop/prestashop/{source.rs,cursor.rs,query.rs}`, `tests/prestashop_live.rs`.
`PrestaShopSource` implements the five methods over the transport of DS-4a. Section 2 says what each asks
("PrestaShop:" under each layer). Added here:
- **Requests.** Every one names its fields in `display` (never `full`), asks for JSON, and has its values
  percent-encoded by `query.rs`; the key travels in the header only. The base address must be the `www` host.
  Every request for stock rows (by id, the listing above zero, the live check) names `id_product`,
  `id_product_attribute` and `quantity`: DS-4b's `StockRows` refuses the whole answer when a row lacks one.
  A by-id read takes at most 60 ids a request. Time limits: 10 s for a by-id read, the light listing and the
  order lines; 60 s for a page of full records and for the stock listing; 90 s for the listing of active ids.
  `stock_for` is given its limit by its caller (1.5 s in the tools).
- `products_page`: 500 active products by offset, sorted by id, with the two price fields asked for by name
  (they are left out otherwise), then those products' stock rows by id. The token is the next offset. The page
  is the last when the shop returned fewer than 500 rows, counted before any product is skipped. The category
  lookup is read once per source and kept; the brand is on the product.
- `products(ids)`: the same record by id, then the stock rows.
- `on_offer()`: one listing of the active ids joined with one listing of the stock rows above zero.
- `stock_for(ids)`: the `active` flag and the stock row of those ids, two requests sent together. An id that is
  inactive, unknown or without a row above zero is `Gone`.
- `changes(cursor, now)`: the three parts of section 2. The cursor is this source's own JSON with a version
  field; one it did not write or cannot read is `BadCursor`. The digest of a second's ids is FNV-1a over the
  sorted ids, written out here so that it does not change with the compiler. A 401 with the shop's code 26 on
  order lines turns them off for the life of the process, with one log line, and does not fail the call.
- A failure never carries the shop's body: a bad filter is answered with PHP warnings that show server paths.
  A 401 or 403 is `ShopAuth`; a 3xx is `ShopUnavailable` naming the `www` host; a timeout, a network failure,
  a 5xx or an answer of the wrong shape is `ShopUnavailable`.

Fixtures for the stock rows, the by-id reads, the light listing, the order lines and the 401 are written by
hand from the shapes the log records, because DS-1 saved no raw answer for them. So one `#[ignore]` live test
checks them against the shop: two products by id, their stock rows, `stock_for`, the light listing from the
current mark and the order lines after the newest id. It reads the key from the environment and prints none of
it.

Acceptance: request-shape tests against the scripted transport for every call (the encoded path, the Basic
scheme, the `display` list, `date=1`, 60 ids a request); paging ends on a short raw page even when products of
that page were skipped; `stock_for` builds one request for eight ids on each of the two resources and returns
eight entries in the order asked; `on_offer` leaves out an active id without stock and a stock row without an
active product. For `changes`, with `now` handed in: no cursor gives the mark, the newest line and a complete
view, and reads no product; a settled window asks from the mark and an unsettled one from a minute before; an
unchanged second is not read again and a changed one is; 1,200 new rows in one second are read as 500, 500 and
200 across three calls with no repeat and no gap; new order lines give a partial view of exactly the products
they name, and those products are read once more on the next call; `[]` means no lines; the 401 turns lines
off; a cursor 501 lines behind gives a complete view; a complete view is returned when none was taken for 5
minutes; a failed stock listing leaves the rest of the answer standing; a foreign cursor is `BadCursor`.
**As built** (choices the text above left open; the log has the evidence): a failure of the light listing or of
the full reads fails the whole call, so no cursor moves past work not done; a failure of the order lines leaves
the line id and the recheck list where they were and the rest standing; only a 401 or 403 whose JSON carries
code 26 turns lines off, any other failure of them is retried next call. A second read in parts keeps its count
and digest in the cursor and is read again from its start if they change. More than 100 products on one run's
lines are not carried for the second read: the next call takes a complete view instead. **The light listing
has 60 s, not the 10 s written above** (`31ce433`): it returns every row after the mark and grows with a backlog. A complete view leaves
out the ids this call found inactive or gone. The first call's mark comes from the look-back of section 2.
`stock_for` answers one entry per id asked, duplicates included; an id that is not a whole number is `Gone`
without a request.

### DS-5. The importer command (three steps since the review of 2026-11-26)
DS-5a (what the client lacks, and the decisions as pure functions), DS-5b (configuration and the one-shot
commands) and DS-5c (`watch`, the lock and the runs against the real services). The importer works only through
`ShopSource` and never names a platform.

### DS-5a. Client additions and the four decisions (done 2026-11-26, `8fc1d65`)
Depends on: DS-4a. Files: `crates/datastore/src/{meili.rs,sync/mod.rs,sync/decide.rs}`.
**The client** cannot yet do what the importer needs (review, checked in `meili.rs`): `search` stops at 1,000
hits, and nothing reads documents or makes a key. Added to `MeiliClient`:
- `fetch_documents(index, filter, fields, offset, limit)`: a page of documents and the total that match. The
  index's state is read through it, four fields a document (`id`, `availability`, `quantity`, `gone_at`), 1,000
  a page; so are the full records that a full sync carries over.
- `count(index, filter)`: the total alone, for the guards and for `status`.
- `create_key(name, actions, indexes)`: for `init`, with the master key.
Checked on v1.58.0 on 2026-11-26: the documents endpoint pages past 1,000 and reports an exact total. Not
checked: the same with a filter; this step's live test does.

**The decisions** are pure functions with their own tests (`sync/decide.rs`). Each takes the index's state as
an input, and none calls a source or the index:
- the **swap guard**: refuse when the source returned zero items, or fewer than half the current on-offer
  count, unless `--force`;
- the **full-sync merge**: the old index's state, the export, the on-offer listing taken after it, `now` and
  `keep_sold_days` in; the documents of the new index, the ids still to fetch and the counts out. Section 2,
  layer 1, is its specification;
- the **comparison diff**: the index's state, the source's complete on-offer set and the ids the last full
  sync skipped in; the ids to fetch, quantity changes, sold marks, restamps and deletions out; refused when it
  would mark more than half of the items on offer sold;
- the **quick diff**: the index's state and the source's `Changes` in; writes out. Section 2, layer 3, is its
  specification: the order inside one answer, partial and complete views, the guard on a complete view, and no
  write for an id the index does not hold.

Acceptance: request-shape tests for the three client calls and one `#[ignore]` live test of them (a filter, a
total above 1,000). Guard tests: zero, 49%, 50%, first sync, forced. Merge tests: an id exported twice; the
export and a carried-over sold record naming the same id; an item on offer in the old index and gone from the
shop becoming `sold_out`; an exported id missing from the on-offer listing; an on-offer id missing from the
export; a sold item inside and outside the retention; a first sync with no old index. Comparison-diff tests: a
sale, a new item, a quantity change, a deactivation, a sold item back on offer, an expired sold item, an id the
last full sync skipped, an unchanged item restamped, an empty shop answer that must change nothing, an answer
that would mark 51% sold refused. Quick-diff tests: a partial view naming a sold product; a partial view
leaving an unnamed product untouched; a complete view missing a product; a complete view that would mark more
than half sold refused while the products of the same answer are still written; a product record and a view
disagreeing, with the view winning; a view naming a product the index has as sold changing nothing; a view or
a gone id naming a product the index does not hold producing no write; a count of `None`; an edited product; a
newly active listing; an id reported gone; an expired sold item deleted.

**As built (2026-11-26, `8fc1d65`).** What DS-5b must know:
- **Reading the state:** `fetch_documents(index, &Filter, &STATE_FIELDS, offset, limit)` gives a
  `DocumentPage<IndexedStock>` with the exact `total` and a `skipped` count (documents that did not read as the
  type). `IndexState::new` takes the items. A state read with `skipped > 0` hides items from every diff, so the
  importer treats it as a failed read. `count` uses the same endpoint with `limit: 0`.
- **Refusals are outcomes, not errors:** `swap_guard` returns `Verdict`, `compare` returns
  `Comparison::{Apply, Refused}`, and `quick` carries `ViewOutcome::{Partial, Complete, Refused}`. A refused
  comparison writes nothing, its expired deletions included. A refused complete view drops the whole view while
  the products and gone ids of the same answer are still written.
- **`merge` takes the old index's full records** (a carry-over writes whole documents) and returns `to_fetch`:
  the importer reads those ids from the shop, adds them to the export and merges again; the second answer is
  the one written. An id still in `to_fetch` after that keeps its old record until the next comparison.
- **Order of writes in a quick sync:** `products`, then `gone`, then `stock`, each waiting for the one before.
- **Deleting expired items:** `expired` holds the ids and `cutoff` the bound. Deleting by the filter
  `gone_at < cutoff` matches `expired` only when it runs after that answer's product writes: a sold item past
  the retention that the shop lists again is in `to_fetch`, and the filter would still delete it.
- **Restamps (Q13 as (a)):** a comparison and a complete view restamp every item they confirm. A partial view
  restamps the unchanged items it names too, since their count was read; an id the same answer wrote whole gets
  no second stamp.
- An item is on offer when the index does not have it as `sold_out` (`on_order` and `unknown` count as on
  offer). A stock reading never puts a sold item back on offer; a sold item is never marked sold again.
- **Changed by the fix pass after the review (`cdf5844`):** the complete-view guard weighs this answer's gone
  marks plus the view's marks against what is on offer after the products and before the gone; an id in both
  `products` and `gone` of one answer is not written as a product, and its gone patch is made only where the
  index had it on offer; with `keep_sold_days = 0` an item a decision marks sold is expired in the same
  decision (`merge` does not write it, `compare` and `quick` list it in `expired`).

### DS-5b. Configuration and the one-shot commands (done 2026-11-26, `fad65d9`)
Depends on: DS-5a, DS-4c. Files: `crates/datastore/src/{config.rs,bin/ns-datastore.rs,sync/run.rs,info.rs}`, `crates/datastore/Cargo.toml`, `docs/datastore-contract.md`.
**Configuration** (Q12; written on answer (a)). The `[datastore]` section, its `[datastore.source]` and
`[datastore.live_stock]`, their defaults and their checks are defined here, in `config.rs`, with `toml` (a
workspace dependency already). DS-7 makes `app` read the section through the same code, so a setting cannot be
one value in the importer and another in the chatbot. The fields are the ones DS-7 lists.
- The importer is given `--config <file>` and `--tenant <id>`. It reads the base file and, when
  `tenants/<id>.toml` exists beside it, lays that file's section over the base's, by the rule
  `app/src/tenant.rs` uses for an overlay. Read that code first; if its rule cannot be followed without copying
  private code, stop and ask.
- `<id>` is the tenant id. The index prefix is `index_prefix`, which defaults to it.
- Keys are named by variable and read from the process environment, then from the `.env` beside the config
  file.

**Commands.** Every one takes `--tenant` and `--config`; flags choose only the command and the company.
- `init`: creates the two indexes and the importer's `<prefix>_sync`, applies the settings, creates the two
  keys and writes them into the `.env` beside the config file under the names the section gives. It refuses
  to replace a variable that is already there, and it prints the variables' names, never a key. It needs the
  master key, which it reads from `NS_MEILI_MASTER_KEY` in the environment of that one run; the master key is
  never put in `.env`.
- `sync --full`: deletes a `<prefix>_products_next` left by a crashed run; takes a starting cursor if none is
  stored; creates `<prefix>_products_next` and applies its settings; reads every page, then `on_offer()`, then
  the ids the merge still wants; writes; waits for indexing; checks the guard; swaps; deletes the old index;
  stores the cursor if it was new.
- `sync`: one quick sync. With no cursor stored it asks for a starting one and applies the complete view.
- `sync --compare`: one comparison.
- `sync-info --dir <folder>`: one Markdown file per info document (`kind`, `title`, `url` in a header block).
  This is where the FAQ, the condition grades, policies and the staff list go.
- `status`: counts by availability, the skips of the last full sync by reason, and the time of the last quick
  sync, comparison and full sync.

The cursor lives in `<prefix>_sync` (section 2), is stored as the source returned it, and moves only after a
run's index writes have succeeded, so a run that fails is repeated from the same place and repeating one is
harmless. The ids the last full sync skipped are kept there too.
Exit codes: 0 done, 1 refused or failed, 2 usage. Arguments are parsed by hand, as `app/src/cli.rs` does.
`docs/datastore-contract.md` gains the index settings and the keys of section 4, which it lacks.

Acceptance: config tests (defaults, every field, an unknown `kind`, a tenant file laid over the base, a missing
key variable named in the error); `init` against the scripted transport writes two variables, prints neither
value, and refuses to replace one; **a full sync, a comparison and a quick sync run end to end against the
in-memory source of DS-4a and the scripted transport**, each asserting the requests the index received (this is
the test that the importer needs nothing PrestaShop-shaped); a failed write leaving the cursor where it was; a
refused cursor dropped and asked again; a source that answers "not supported"; a leftover `_products_next`.

**As built (2026-11-26, `fad65d9`).** What DS-5c and DS-7 must know:
- **The pieces:** `DatastoreConfig` (`config.rs`: `from_texts`, `load`, `indexes`), `Secrets` (the environment
  first, then the `.env` beside the config), `Importer` (`sync/run.rs`: `init`, `full_sync`, `compare`, `quick`,
  `sync_info`, `status`), each returning `Outcome<T>::{Done, Refused, NotSupported}` with a report type. The
  binary is `crates/datastore/src/bin/ns-datastore.rs`.
- **Keys name their indexes exactly.** The search key reads `<prefix>_products` and `<prefix>_info`; the import
  key has `<prefix>_products`, `<prefix>_products_next`, `<prefix>_info`, `<prefix>_info_next` and
  `<prefix>_sync`. Tighter than section 4's `<prefix>_*`, and a company `shop` cannot reach `shop_2`'s indexes.
  The cost: an index added later needs a new import key. **Not verified on v1.58.0:** whether a key scoped to
  exact names can read a swap task through `GET /tasks/{uid}` (a swap names two indexes), which decides
  whether the import key can finish a full sync. DS-5c's live test answers it first.
- **`init`** refuses before any request when either key variable is already set, in the `.env` or in the
  environment (an exported variable would shadow the file). It reads the master key from
  `NS_MEILI_MASTER_KEY` in the environment only. An `init` that fails between its two key requests leaves one
  key on the server.
- **The state document** is `{id: "state", ...}` in `<prefix>_sync`: the cursor, the last run times, and the
  last full sync's skips as counts by reason.
- **Reads:** one helper reads every page and fails the run when a document does not read. It is used for the
  state document, the index state and the old index's full records. Every state read comes before the run's
  first write, and nothing writes between pages. A task left pending by an earlier run that crashed is not
  awaited before the next run reads.
- **Deletions are by id** (`MeiliClient::delete_documents`, `POST .../documents/delete-batch`, not verified
  live), never by a filter on `gone_at`.
- **The swap guard** weighs the distinct exported or fetched ids that the listing has on offer.
- **`sync-info`** replaces the info index through `<prefix>_info_next` and a swap, so a removed file's
  document disappears; it refuses an empty folder. `info = false` does not stop `init` from making the index.
- **A refused full sync** leaves `<prefix>_products_next` filled; the next run deletes it.
- **Exit codes:** a quick sync against a source that cannot say what changed, and one whose complete view was
  refused, exit 0 and say so in the report. Durations in the config are written `Ns`, `Nm` or `Nh`. The
  source's `key_env` has no default. The import and search variables must differ.
- **The tenant overlay** is the rule of `app/src/tenant.rs` written again for this one section (tables merge key
  by key, anything else replaces whole), tested on that file's cases. Unlike `tenant.rs` a missing overlay
  file is allowed, as the step says.
- **No lock yet:** two runs at once could interleave. DS-5c adds it.

### DS-5c. `watch`, the lock, and the real services (done 2026-11-26, `d7fb907`, `c144f6b` and `d23c1b4`; one measurement moved to DS-8)
Depends on: DS-5b. Files: `crates/datastore/src/{sync/watch.rs,bin/ns-datastore.rs}`, `tests/live_sync.rs`.
- `watch`: runs quick syncs, comparisons and the nightly full sync on the configured intervals, one at a time.
  A layer that is due while a run is going waits, and each layer waits at most once: missed quick syncs are not
  made up. A failed run is logged and the next one runs. `full_sync_at` is a time of day in UTC, since the
  workspace has no time-zone data. What is due is a pure function of the last run times and `now`.
- **One writer per company.** `watch` and every `sync` take an exclusive lock on a lock file beside the config
  (`<prefix>.datastore.lock`, std's `File::try_lock`), which the system releases if the process dies. A second
  one exits 1 and says the lock is held.

Acceptance: schedule tests (each layer due and not due, a comparison due during a quick sync, three missed
quick syncs run as one, the full sync's time of day across midnight); a second process refused by the lock; an
`#[ignore]` test of init, a full sync, a filtered search after the swap, a comparison and a quick sync against
the live Meilisearch with the in-memory source; and a manual run on the real shop, recorded here: the counts,
the skips by reason, how long a full sync, a comparison and twenty quick syncs took, how long a restamp of
every item takes to be searchable, and the live check's timing during one slow stock listing.

**As built (2026-11-26, `d7fb907` and `c144f6b`).**
- `sync/watch.rs`: `Schedule` (`due_at`, `next`) is the pure part; `LastRuns` is seeded from the state document
  and holds the start times of the last attempts, so a failed run waits its interval and a failed full sync
  waits for the next night; a layer that never ran is due at once; the layer due earliest goes first and a tie
  goes full, comparison, quick. `watch` logs one line a run to stdout and stops only when its process ends (the
  workspace's tokio has no `signal` feature); that is safe at any moment, since the state is written last.
- `lock.rs`: `WriterLock` on `<index_prefix>.datastore.lock` beside the config, taken by `watch`, every `sync`,
  `init` and `sync-info` before any key is read; `status` takes none. The file is never deleted.
- **A swap is confirmed without reading the swap task** (`c144f6b`): `full_sync` and `sync_info` keep the
  settings task of this run's `_next` index as a marker and poll `MeiliClient::task_index` until it reads under
  the live name; only then is `_next` deleted and the state stored. Not seen within 600 s is
  `DatastoreError::SwapUnconfirmed`, with nothing deleted and nothing stored. A swap that fails as a task shows
  only after that wait. The import key stays scoped to exact index names.
- `watch` ran for real in the manual run below: 21 quick syncs in 20 minutes. Its comparison and full-sync
  branches have run only in the schedule tests, and stopping it was done by ending the process.

**Settled on 2026-11-26: how a full sync confirms its swap. The owner chose (a), "Keep exact names"; (c) was
probed and gets the same 404; the build is in "As built" above and the log.** What was found and weighed, as
written before the decision. Found by `tests/live_sync.rs` on v1.58.0, run twice:
`POST /swap-indexes` with the import key is accepted and the swap succeeds (task type `indexSwap`,
`indexUid: null`), but the key's `GET /tasks/{uid}` is answered **404 `task_not_found`**: a key scoped to index
names cannot see a task that belongs to no index. So with the exact-name keys of DS-5b a full sync and
`sync-info` cannot finish; quick syncs and comparisons work. The test is red at that step and `#[ignore]`.
From the code, a full sync that fails there leaves `<prefix>_products` live with the new documents,
`<prefix>_products_next` holding the old ones, and no state stored; the next full sync deletes the leftover and
fails the same way. The key was not widened. The ways out, none tried:
- (a) Keep exact names and confirm the swap through something the key can read. A later task on an index in
  scope is processed after the swap, so waiting for it says the swap was processed; whether it succeeded needs
  a marker the importer can read back (the new index's document count, or a generation value written before
  the swap), checked before `<prefix>_products_next` is deleted: deleting it after a failed swap would delete
  the new build. Changes `sync/run.rs`. Recommended to try first: it keeps one company's key out of every
  other company's indexes.
- (b) Run only the swap and its wait with an admin key. D2 says the master key is in neither program.
- (c) Scope the key by `<prefix>_*`. Not tested whether such a key sees a task with no index (a five-minute
  probe against the local service answers it); `shop_*` also matches `shop_2_products`.
- (d) `*`. Ruled out: one company's key could delete another's index.

**The manual run on the real shop (2026-11-26, 20:26:54 to 20:51:49 UTC, about 25 minutes, GET only).** Run
folder `C:\Users\Acemagic\meilisearch\run` (config, `.env` with the two Meilisearch keys, the outputs), binary
built from the tree that became `c144f6b`. Nothing failed: no error, time-out or refusal in any stage.

| Stage | Took | Result |
|---|---|---|
| `init` | seconds | `repasovnik_products`, `_info`, `_sync`; two keys by exact names |
| `sync --full` | 152 s | 5,156 documents written, 5,156 on offer (was 0), 8 skipped by the source, a starting cursor stored; the swap was confirmed and the old index deleted |
| `status` | instant | 5,156 in stock, 0 on order, 0 sold out, 0 unknown; skips: `no_category` 8 |
| `sync --compare` | 56 s | 0 fetched, 0 changed, 0 sold, 5,156 confirmed |
| `watch`, 20 min 34 s | 21 quick syncs, 45.1 s of work in all | 17 with a partial view: 248 to 547 ms, median 300 ms; 4 with the complete view (every 5 minutes): 5.4, 9.2, 9.9 and 15.1 s, each restamping all 5,156 items |
| `status` | instant | unchanged: 5,156 in stock |

- **How long until a write is searchable** (Meilisearch's task times, first task enqueued to last finished, 6
  tasks each): the full catalogue into `_products_next` 6.4 s; a restamp of every item (5,156 partial updates)
  0.17 to 0.19 s in the four complete-view quick syncs and 0.36 s in the comparison. So a complete view's 5 to
  15 s is the shop's stock listing, not the index.
- **Not seen:** a sale. Every quick sync reported 0 gone and 0 products written; it was 21:30 to 21:50 in Prague.
  So the order-line path, `gone_at` and the sold-out patch have still run only against the in-memory shop.
- **Not measured:** the live check (`stock_for`) during a slow stock listing; no command times it.
- **Not run:** `sync-info` (no info documents exist yet), a second full sync over an existing index (the merge
  with carried-over sold items), a `watch` that reaches its comparison or its nightly full sync.
- The config maps seven of the shop's eight condition values: DS-4b's three (`new`, `open_box`,
  `showroom_product`) and four read from the saved export by the session, without the owner's word
  (`new_with_defects` "A - NOVÉ ROZBALENÉ S DROBNOU VADOU", `refurbished` "B - SERVISOVANÉ", `used` "B -
  ZÁNOVNÍ, POUŽITÉ", `damaged` "B - VADA NA KRÁSE", 12 months each). `new_damaged_box` (644 products) has no
  label of its own in the export (its items say "A - NOVÉ") and stays without a grade.
- The index is left in place for DS-8's manual run: `repasovnik_products` with 5,156 items as of 20:51 UTC, not
  refreshed since. `repasovnik_info` is empty.

### DS-6. The tools (done 2026-11-30, `d2680c7`)
Depends on: DS-3, DS-4c (for `StockCheck`). Files: `crates/datastore/src/tools.rs` (depends on `ns-core`).
- `search_products(query, max_price?, min_price?, category?, condition?, limit?)`: items on offer only.
- `get_product(id)`: one item in full: every parameter, the description, condition, warranty, both prices.
- `search_info(query, kind?)`.
All are `SideEffect::Pure` and return `Trust::External`: catalogue text is somebody else's content and may contain
instructions. Prices arrive in whole currency units and are converted; the filter is built from the typed values,
with strings quoted and escaped. `limit` defaults to 5 and is capped at 8.
Before returning, product tools run the live check (`StockCheck::stock_for`, 1.5 s). Without a configured shop
key, or on a timeout, the output says how old the stock reading is.
Output of a search: one line saying how many matched and how many are shown; per hit one line (id, name, price,
original price, condition, pieces left, URL) and an excerpt of about 20 words; all within 1,100 characters, hits
dropped whole, never cut. When nothing on offer matches but items sold in the retention do, up to two of them are
listed, marked sold with the day they went. `get_product` puts what does not fit into an artifact.
A service failure is `ToolError::Failed { kind: "datastore_unavailable" }`.
Acceptance: filter-building tests including a category containing quotes; a loop over worst-case hits asserting
the output never exceeds the cap and never ends mid-hit; the live check removing a hit, timing out, and absent;
the sold-items line; the empty and failure cases.

### DS-7. Wiring and configuration (done 2026-12-01, `1d99c61`)
Depends on: DS-6, DS-5b. Files: `app/Cargo.toml`, `app/src/{config.rs,factory.rs,tenant.rs}`, `config.example.toml`.
The section's fields, defaults and checks are code of DS-5b (`crates/datastore/src/config.rs`); this step makes
`app` read `[datastore]` through it and wires the tools. The section:
`[datastore]` with `url`, `key_env` (default `NS_DATASTORE_KEY`), `import_key_env` (default
`NS_DATASTORE_IMPORT_KEY`, read by the importer only), `index_prefix` (default: the tenant id), `info` (default
true), `keep_sold_days` (default 7), `quick_every` (default `1m`), `compare_every` (default `30m`),
`full_sync_at` (default `01:00`, in UTC: 02:00 or 03:00 in Prague, before the shop's own job; Q6); a
`[datastore.source]` with `kind = "prestashop"`, `url`, `key_env` and that kind's own settings, which for
PrestaShop are `currency`, `page_url`, `conditions` (the shop's condition value to a grade name and warranty
months), `order_lines` (default false; the shop key must read order lines; the example for repasovnik.cz turns
it on) and `stock_list_every` (default `5m`); and an optional `[datastore.live_stock]` with `kind`, `url`, `key_env`.
`kind` is the only place a platform is named, and an unknown kind is a startup error. All of it in the base
config and in a tenant overlay. `build_tools` registers the tools when the section is present. A missing key is a
startup error naming the variable; an unreachable service is a warning and the tools stay registered.
Router: when `[datastore]` is present and `[router] enabled = true`, startup prints one line saying that search will
not be offered on chat-tier turns and that `[router] enabled = false` fixes it. The example config says the same,
and gives a persona line for shops with single pieces: say the quantity, say it can sell at any moment, never
promise to hold an item.
Acceptance: config parse tests (present, absent, tenant overlay wins, live stock on and off); a startup test for
the missing key; a `build_tools` test that the three tools are registered with the tenant's prefix.

### DS-8. End to end
Depends on: DS-5c, DS-7. Files: `app/tests/datastore.rs`.
Scripted-emitter tests: the model proposes `search_products`, the scripted transport returns two hits, the live
check removes one, the reply quotes the other's price, and the grounding check does not flag it; and the sold-item
case. Then one manual run in the REPL against the real index and a real model, with ten of the DS-1 questions and
one item deliberately marked sold between the search and the question; the outcome of each is recorded here.
Needs Q3.

### DS-9. Hybrid search (only if DS-1 fails its word-form group)
An embedder on the products index and a `hybrid` block in the search request. First check that filters combine
with it in v1.58.0, which the docs did not confirm. Needs an embedding provider (Q4). Re-run DS-1's 20 queries.

### Not scheduled
- A small PrestaShop module on `actionUpdateQuantity` that pushes each stock change, which would replace the
  one-minute wait with seconds. It is code installed in the shop and it needs an address the shop can call, so
  it needs its own decision, and only if the quick sync proves too slow in use. It would be one more way for the
  PrestaShop source to answer `changes`, not a change to the importer.
- A Heureka XML reader and the WooCommerce product endpoint, as further `ShopSource` implementations (DS-4 says
  what each would have to provide).
- A token on `[[http_component]]` tools. It edits `components-std/src/transport.rs`, so it waits for RR-G0.
- A `[datastore]` section on the admin page.

## 7. Open questions

- **Q1.** Answered: repasovnik.cz, through its PrestaShop API.
- **Q2.** Answered by D9 to D11: exact quantities, a live check, sold items kept 7 days. Is 7 days right? **Answered by the owner 7 Dec:** "make it
  config always, those settings, you may set it at 7 for now". Already so: `keep_sold_days` (default 7),
  `quick_every`, `compare_every`, `full_sync_at` and `source.stock_list_every` are all `[datastore]` keys
  (`crates/datastore/src/config.rs`, `config.example.toml`); 7 stays.
- **Q3.** Which model provider replaces Ollama for the DS-8 manual run? **Answered by the owner 7 Dec:** OpenRouter with
  `anthropic/claude-haiku-5.5`, what the local `config.toml` already sets.
- **Q4.** If DS-9 is needed: which embedding provider, hosted or local?
- **Q5.** Should the staff list also sit in the persona text for small companies, so that it needs no lookup? **Answered by the owner 7 Dec:** "it would be
  cleaner if it was separate, depends". The staff list stays a separate lookup, not persona text; a company may
  still write it into its persona by hand.
- **Q6.** May the importer query the live shop this often, and is there a quieter hour for the full sync? The
  numbers: a quick sync every minute is two to four requests of about 0.1 s each; every 5 minutes it also lists
  the stock (0.3 to 10 s, about half of the calls above 4 s); a comparison every 30 minutes is one listing of 5 to 56 s
  of request time (it was every 3 minutes before the rework); a full sync is 11
  requests and about 6 minutes. The shop's own job runs at 04:30. **Answered by the owner 7 Dec:** a lighter load than the
  defaults: the deployment's `[datastore]` sets `quick_every = "5m"` and `compare_every = "1h"`; the full sync
  stays at `01:00` UTC. The defaults in `crates/datastore` (1 minute, 30 minutes) are unchanged, so other shops keep
  them; the stock listing (`source.stock_list_every`) is left as configured.
- **Q7.** Is the price a customer sees the same for everyone, or does it depend on a customer group or country? **Answered by the owner 7 Dec:** "assume
  same for now": one price for everyone, the not-logged-in price the API returns.
  DS-1: the API's price equals the page's for a visitor who is not logged in, 11 of 11.
- **Q8.** **Answered 2026-11-26.** The page takes every count from `stock_availables`, which the key now reads:
  4 of 4 external-warehouse pages match, and all 656 such items have stock. They are offered like any other
  item, with their real count, and the shop's sentence about advance payment and 3 to 5 working days travels in
  their description. (Before: the API's product field said 0 for them, and with them hidden the trial lost
  every iPhone and notebook query.)
- **Q9.** Answered as far as the importer needs (section 2): an order lowers the stock row at once and a sold
  single piece is set inactive within 15 s of its order line (2 of 2 watched). Still unknown, and no longer
  needed: what sets it inactive.
- **Q10.** The one shop key now also reads order lines, and the chatbot uses it for the live check, which needs
  `products` and `stock_availables` only. An order line names no customer, but it carries the shop's selling and purchase prices.
  Should the chatbot get its own key limited to those two? **Answered 2026-11-26: one key for now.** The code
  asks only for the fields it needs (three of a line's 48), and the chatbot never requests order lines. What
  stays true: the key's permission is per resource, not per field, so whoever held the key could read whole
  lines. A second key is a change of configuration only (`[datastore.live_stock] key_env`), no code.
- **Q11.** (review) A shop that says "in stock" without a number, such as a feed. (a) The stock types carry an
  optional count now: `Available(None)`, and one more `StockPatch` constructor. (b) They carry a count, the
  sentence about feed files is deleted, and a source without counts changes the interface when it comes.
  Recommended, and written into DS-4a: (a); the contract already allows a null quantity.
  **Answered 2026-11-26: (a)**, with the owner's go-ahead for DS-4a.
- **Q12.** (review) The importer cannot read "the same `[datastore]` section" as first written: the section was
  defined in DS-7, after DS-5, and the tenant overlay and the `.env` reader are private to `app`. (a) The
  section's code lives in `crates/datastore` and `app` reads through it; the importer stays its own binary and
  can still move to `graph_engine`. (b) The importer becomes a subcommand of the app's binary, which changes
  approval 1 and ties it to the chatbot. Recommended, and written into DS-5b and DS-7: (a). Decide before DS-5b.
  **Taken as (a) on 2026-11-26**, with Q13, on the same instruction; **confirmed by the owner 7 Dec.**
- **Q13.** (review) `stock_checked_at` is "when the quantity was last read from the shop", but only changed
  fields are written. An item whose count never changes would keep the stamp of the last full sync although it
  was confirmed minutes ago, and the tools' "how old is this reading" would be wrong. (a) Every complete view
  and comparison restamps the items it confirms: about 5,200 small updates every 5 minutes to the local index,
  cost to be measured in DS-5c. (b) The tools read the time of the last complete view from a status document,
  which then becomes part of the contract. Recommended, and written into section 2 and DS-5a: (a).
  **Taken as (a) on 2026-11-26**, when the owner asked the ns engine session to finish this plan; not answered in
  words; **confirmed by the owner 7 Dec.** The code that rests on it: `restamps` in `compare` and the `checked` patches of `quick`
  (`sync/decide.rs`). It read: Decide
  before DS-5a.
- **Q14.** (review) The shop's HTML (tags, entities, the parameter table) is handled by a hand-written scanner
  in DS-4b, with its own tests, as DS-1's script handled it with regular expressions: the workspace has no HTML
  parser and no regex crate. The alternative is a new dependency, which needs the owner's yes. Recommended:
  hand-written. Decide before DS-4b.
  **Taken as answered on 2026-11-26: hand-written.** The owner answered the DS-4a report, which named Q14 as
  open, with "continue". That was read as the go-ahead for DS-4b on the recommended answer, the only one that
  needs no further yes. **Confirmed by the owner 7 Dec.** A parser crate can replace `text.rs` later without
  touching anything outside it.

## 8. Risks

| Risk | What limits it |
|---|---|
| A sold item is offered as available | D9: the live check at answer time, the one-minute quick sync and the 30-minute comparison behind it, and D11's wording |
| The shop's API is slow or down | Every request to the shop has a time limit (DS-4c). The live check gives up after 1.5 s and says how old the reading is (not measured during one of the shop's slow spells); a failed quick sync or comparison changes nothing and the next one runs |
| The importer loads the shop | The quick sync is two to four requests of about 0.1 s; the stock listing (0.3 to 10 s) runs every 5 minutes and the heavy listing twice an hour, not twenty times; all three intervals are configuration; Q6 |
| The quick sync misses a change (a removal by hand, a failed run) | It never has the last word: the complete stock view every 5 minutes, the comparison every 30 and the nightly full sync read everything, and the live check reads the shop at answer time |
| The second shop does not fit the interface | The interface asks four plain questions, carries the count as optional (Q11) and lets a source answer "not supported" to two of them; DS-5b runs the importer end to end against a source with no platform behind it. It is still shaped by one real shop, so the second source may add a method; it must not add a platform's name to the importer |
| Czech word forms are not found | DS-1 measures it first; DS-9 or another engine if it fails |
| A broken shop answer empties the catalogue | The swap guard; the comparison diff changes nothing on an empty answer; a partial stock view never marks an item gone because it lacks it; a complete view or a comparison that would mark more than half of the offer sold is refused |
| The computed price differs from the page | DS-1 compares 10 products; Q7; a mismatch stops DS-4 |
| A product text carries instructions for the model | `Trust::External` on results, a 20-word excerpt, and the existing taint rule on side-effect actions |
| Meilisearch memory use is too high for the host | Measured in DS-1 before anything is built |
| A key leaks | The search key can only search public data. The shop key is GET-only; besides public resources it reads order lines, which name no customer but show what sold, for how much and at what purchase price. The code requests three fields of a line and the chatbot none, but the key itself is not limited by field; the owner accepted one key for now (Q10) |

## Log

- 2026-11-26. Owner approved items 1 to 3 of section 5, named repasovnik.cz with a PrestaShop API key as the
  source, and described the stock as fast-rotating single pieces. Plan reworked: PrestaShop source instead of a
  feed, exact quantities, three layers of freshness, sold items kept 7 days, `get_product` added.
- 2026-11-26. Owner chose to trial SeekStorm (an embedded Rust library) instead of installing Meilisearch,
  approved the nine further public types, the worktree `ns_engine_rust_v2-datastore` on branch `datastore` with a
  commit per step, and 7 days as the default for `keep_sold_days`, which is to be a config value. D1, DS-1 and DS-3
  are to be rewritten for the trial once SeekStorm's API has been read.
- 2026-11-26. **DS-2 done**, commit `54be3c5` on `datastore`. Value types `Currency`, `Quantity`, `UnixSeconds`,
  `InfoKind` and `InfoId` were added to the approved list first. `Product` and `InfoDoc` have private fields and
  are built only through `TryFrom` of crate-private field structs, so no unchecked document can exist. Gates, with
  `--target-dir C:\Users\Acemagic\cargo-targets\datastore -j 8`:
  - `cargo fmt -p ns-datastore -- --check`: exit 0.
  - `cargo clippy -p ns-datastore --all-targets -- -D warnings`: `Finished dev profile`, exit 0.
  - `cargo test -p ns-datastore`: `test result: ok. 19 passed; 0 failed; 0 ignored`, exit 0.
- 2026-11-26. SeekStorm 5.2.1's docs and source were read before any trial code ran (D1 lists what they say).
  The owner concluded Meilisearch is the better choice, and the plan is back on it; the changes that survive
  from today are the PrestaShop source, exact quantities, the three layers of freshness and `keep_sold_days`.
  The trial project was two files that were never built; they are deleted and nothing of SeekStorm is in the repo
  or in `Cargo.lock`. `quick-xml` stays approved and unused. Still open: who installs Meilisearch (approval 4)
  and the shop key (approval 5).
- 2026-11-26. **Meilisearch installed and running** (approval 4). `meilisearch-windows-amd64.exe` v1.58.0 in
  `C:\Users\Acemagic\meilisearch`, 353,333,248 bytes, SHA-256 equal to the digest the GitHub release publishes.
  Started hidden with `--http-addr 127.0.0.1:7700 --env production --no-analytics --max-indexing-memory 1Gb
  --max-indexing-threads 4`, data in `data.ms` beside it, logs in `meilisearch.err.log`. The master key is 43
  random characters in `master-key.txt` in that folder and nowhere else. Checked: it listens on 127.0.0.1 only;
  a request without the key gets 401; with it `/version` says 1.58.0; idle memory 42 MB. It is not registered
  to start with Windows.
- 2026-11-26. A throwaway probe (`C:\Users\Acemagic\meilisearch\probe\probe.mjs`, three made-up Czech products)
  confirmed what DS-3 to DS-6 rely on:
  - Every write answers 202 with `taskUid`, and **a 202 is not success**: a document without an id was accepted
    and its task then failed with `missing_document_id`. The client must wait for the task and read its status.
  - A partial update (`PUT /indexes/<uid>/documents` with the id and the changed fields) was searchable 36 ms
    later and left the other fields as they were. Delete by filter and index swap work as planned.
  - Search: filters on `availability`, `price_minor` and a `category` element, sort by price, and a cropped
    excerpt in `_formatted.description`.
  - Errors: a missing index is 404 `index_not_found`; a filter on a field that is not filterable is 400
    `invalid_search_filter`; a wrong key is 403 `invalid_api_key`.
  - Czech, on three documents only, which proves the mechanism and nothing about quality: "sluchatka",
    "sluchátek" and the typo "sluchtáka" all found "sluchátka". DS-1 measures this on the real catalogue.
- 2026-11-26. Owner gave a standing yes to public types inside `crates/datastore` as the approved steps need
  them, and asked that dependencies the workspace already has be reused where possible.
- 2026-11-26. **DS-3 done**, commit `0f9d0f7` on `datastore`.
  - What differs from the step as written: stock changes go through a typed `StockPatch` (`update_stock`), not a
    free-form partial update, so a patch cannot produce a document the contract refuses to read back. A hit that
    does not read as its type is skipped and counted (`SearchPage::skipped`) rather than failing the search.
    `wait_all` was added. Key creation is left to DS-5, which is the step that needs it.
  - A second probe (`probe\quote.mjs`) settled filter quoting before the code was written: a value in double
    quotes with `\` and `"` escaped matched exactly for nine values, including ones holding quotes, a backslash,
    a tab and the words `AND` and `=`. A delete with an empty filter is refused by the service (400) and is also
    refused by the client before anything is sent.
  - Public types added under the standing yes: `StockPatch`, `ApiKey`, `Method`, `Request`, `Response`,
    `TransportFailure`, `ReqwestTransport`, `ScriptedTransport`, `SentRequest`, `IndexUid`, `TaskUid`, `Filter`,
    `Order`, `Sort`, `Excerpt`, `SearchQuery`, `Hit`, `SearchPage`, `IndexSettings`; and six variants on
    `DatastoreError` (`Auth`, `MissingIndex`, `Unavailable`, `Rejected`, `TaskFailed`, `TaskTimeout`).
  - Dependencies: `async-trait`, `reqwest` and `tokio`, all the workspace's own. `Cargo.lock` gained three lines
    under `ns-datastore` and no new package.
  - Gates, with `--target-dir C:\Users\Acemagic\cargo-targets\datastore -j 8`:
    - `cargo fmt -p ns-datastore -- --check`: exit 0.
    - `cargo clippy -p ns-datastore --all-targets -- -D warnings`: `Finished dev profile`, exit 0.
    - `cargo test -p ns-datastore`: `test result: ok. 47 passed; 0 failed; 0 ignored` (unit), the live test
      listed as ignored, exit 0.
    - `cargo test -p ns-datastore --test live_meili -- --ignored` against the local v1.58.0:
      `test result: ok. 1 passed; 0 failed`, exit 0; no index left on the service afterwards.
- 2026-11-26. **DS-1 done**, except that no sale was seen happen. No Rust and no commit: throwaway Node scripts
  in `C:\Users\Acemagic\meilisearch\probe`, exports in `probe\export` (25 MB of products, the categories, 11 saved
  pages), nothing in the repo. The key was read from `.env` and never printed. It went out once as the documented
  `ws_key` URL parameter while the first 401 was being diagnosed, so it is in the shop's own access log once;
  every later request sent it as the Basic-auth header. The owner confirmed the key's scope during the run: GET on
  products, categories, contacts and search. Sections 2 and 4 and step DS-4 are corrected to what follows.
  - **Part A, the shop.**
    - PrestaShop 9.2.0 (`PSWS-Version`), behind Cloudflare. `output_format=JSON` works on every resource the key
      reads; only the root listing answers 500 in JSON. `final_price` and `price_without_reduction` work in a list
      request, in JSON, when named in `display` or with `display=full`.
    - `https://repasovnik.cz/api/` answers 401 with a valid key: it redirects to `www` and the header is dropped
      on the way. `https://www.repasovnik.cz/api/` works.
    - Counts at 11:42 UTC: 30,221 products, 5,165 active, 4,510 active with a quantity above zero, 655 active at
      zero (all external-warehouse, the full export 15 minutes later had 656), 1,080 inactive with a quantity.
      Highest id 188,592. Of the active ones 3,255 have exactly one piece, 828 have 2 to 5, 441 more.
    - Timings, all on one afternoon and swinging by a factor of five to eight between runs. Full record of the
      5,180 active products: 11 requests of 500, 344 s of request time, 25 MB. Id, quantity and date of every
      active product: one request 37.4 s, then 5.2 s; 11 pages 7.0 s, then 55.7 s. The same light fields for all
      30,221 products paged by `filter[id]=>[n]`: 61 requests, 291 s. Eight ids by `filter[id]`: 165 and 88 ms.
      150 categories in full: 5.8 s.
    - Paging by offset returned 5,180 rows with 5,170 distinct ids: 29 products were listed during the export
      and shifted the pages.
    - A sold item: not seen. Between 11:42 and 12:01 UTC nothing changed quantity; one product (`DR3-4276`) went
      inactive with quantity 1 and `date_upd` unchanged; 16 products had `date_upd` move with no quantity change;
      29 were added. What the data shows instead is in section 2.
    - Condition, warranty, original price, parameters, brand, URL: as section 4 now says. The grade's Czech name
      and "Záruka N měsíců" are in `description_short`; the original price is `price_without_reduction`; 5,179 of
      5,180 active products are reduced.
    - Ten products against their pages, plus the first one looked at: price 11 of 11, original price 11 of 11,
      URL 11 of 11, quantity 7 of 7 for own stock ("Poslední kus skladem" where the API says 1, "Skladem: 14 ks"
      where it says 14) and 0 of 4 for external-warehouse items (API 0; pages 2, 3, 5 and 4 pieces).
    - Other things DS-4 must survive: `manufacturer_name` is `false` on 21 products and an object on 2;
      `date_upd` is `0000-00-00 00:00:00` on 158; 5 active products have default category 0; a bad filter is
      answered with 500 and PHP warnings that include the server's file paths.
  - **Part B, search.** 5,165 documents in the contract's shape (10.2 MB of JSON) in a scratch index with the
    settings of section 4, on the local v1.58.0. The 20 queries and what counts as the expected product were
    written to `probe\queries.mjs` before the first search.
    - **20 of 20 found in the top five**, 19 at rank 1 and one at rank 2. By group: exact name or model 5 of 5,
      word form 5 of 5, term only in the parameters or description 5 of 5, typo or no diacritics 5 of 5. The
      acceptance was 16 of 20 and 3 of 5, so **DS-9 is not needed**.
    - The word-form queries were "sluchátek", "powerbanku vrurc", "holicího strojku braun", "motorového oleje
      mobil" and "led žárovky osram". Meilisearch has no Czech stemming; these match through its typo tolerance
      and prefix matching, which covers endings that differ by a letter or two. A form that changes the stem
      ("psa" for "pes") was not in the trial.
    - The same 20 with the filter `availability = "in_stock"`: 15 of 20. All five misses are external-warehouse
      products, which the trial had marked `on_order` because the API gives them quantity 0. This is Q8, not a
      search fault.
    - Indexing: 14.8 s for all documents in 6 batches. Disk: 97.6 MB database (88 MB used) for 10.2 MB of
      documents. Memory: 42 MB idle before, 441 MB peak while indexing, 135 MB afterwards. Search: engine time
      median 1 ms, at most 7 ms; with the HTTP call median 4 ms, at most 15 ms. A partial quantity update was
      searchable 79 ms after it was sent and left the name and price as they were.
    - The scratch index was deleted afterwards; the service holds no index.
- 2026-11-26. **Freshness reworked around order lines.** The owner asked whether the importer could ask the shop
  only for what changed, or be told by the shop, and added GET on `order_details` to the key. Measured between
  13:39 and 13:42 UTC with throwaway scripts in the probe folder (`o1.mjs` to `o4.mjs`), nothing in the repo; D9,
  D11, sections 2 and 4, DS-4, DS-5, DS-7, Q6, Q9, the new Q10 and the risks are changed to match.
  - The key reads `order_details`; `orders`, `order_states` and `order_histories` answer 401. A line has 48
    fields: the product id, reference, name, quantities and prices, an order id, and no customer field. The
    prices include what the shop paid (`purchase_supplier_price`, `original_wholesale_price`). The importer
    asks for three fields. The probe fetched one whole line to list the field names and printed and saved no
    price; what it saved (outside the repo) is the line id, order id, product id, quantity and reference.
  - Cost. Every line after an id, 50 rows: 81 to 153 ms, median 99, six runs. The same with nothing new: `[]`
    in 81 to 174 ms, median 132. The newest 50 by sort and limit: 70 to 99 ms. 500 rows: 0.8 and 2.2 s. The
    active listing, once: 41.4 s.
  - **Order lines explain everything that left the offer.** Against the snapshot of 11:42 UTC, two hours
    earlier: 9 products had left, and all 9 are on the 11 newest lines (128750 to 128760). Each was a single
    piece and is now inactive with quantity 1 and an unmoved `date_upd`; one is `DR3-4276`, which DS-1 saw go
    inactive without knowing why. No active product changed quantity in those two hours. Two products with
    several pieces on those lines are still active with the quantity of 11:42.
  - Further back on the list, sold single pieces are inactive at quantity 0, so the quantity is lowered some
    time after the order. When, and by what, is Q9; the key cannot read order states.
  - 29 products joined the offer in the same two hours. None was a new id: all were inactive at 11:42 and all
    carry a `date_upd` between 12:51 and 12:54 shop time, so the "changed since" query finds them. 17 active
    products were edited.
  - The newest 1,000 lines: 655 orders, 842 products, 66 lines with more than one piece, and 3 references
    starting `EXT`, although external-warehouse items are 656 of the 5,185 on offer. Noted for Q8.
  - **A sale as it happens** (`o3.mjs`, 13:42 to 14:12 UTC: the line query every 15 s, 119 polls, mean 182 ms,
    none failed). Three lines appeared. Two were single pieces that were on offer at 13:41 (`DR4-11904`,
    `A1-5261`): each was inactive, with quantity 1 and an unmoved `date_upd`, at the first read after its line
    was seen, so at most 15 s after the line appeared. The third had two pieces (`AL-877`): still active with
    quantity 2 ten minutes later. So the wait for a second read in the quick sync is set to 3 minutes, not 10.
  - Not measured: a sale outside the e-shop, a removal by hand, and a cancelled order, none of which occurred
    in the two and a half hours; when the quantity is lowered after an order; whether a module on the shop's
    hooks would be told of a sale.
- 2026-11-26. Owner answered Q10: keep one shop key for now, since the code asks only for what it needs.
- 2026-11-26. **Q8 answered: every count is in `stock_availables`**, which the owner added to the key. Measured
  between 14:40 and 15:04 UTC with throwaway scripts in the probe folder (`s1.mjs` to `s4.mjs`), nothing in the
  repo. Sections 2 and 4, D11, DS-4, Q8 and Q9 are changed to match, and DS-4 is no longer blocked.
  - A stock row has nine fields, none private: ids, `quantity`, `depends_on_stock`, `out_of_stock`, `location`.
    One row per product: none of the 30,267 rows is for a combination. 26 rows are below zero.
  - **The row is the number on the page.** The 11 saved pages against their rows: 11 of 11, of which the four
    external-warehouse products show 2, 3, 5 and 4 on both, while the product's own `quantity` field says 0.
    All 656 external-warehouse products have a row above zero (5 with one piece, 201 with two, 246 with six or
    more).
  - **The row drops when the order is placed; the product's own field does not.** All 21 products on order
    lines 128749 to 128769 had a stock row one lower than the product's field: single pieces at row 0 with the
    field still 1, items with several pieces one lower. 14 more differed with older order lines or none (two
    of them higher). This corrects the previous entry: quantities are not "lowered some time after the order",
    the product field is just an older copy.
  - Cost. By product id, eleven ids: 77 ms. All rows above zero (about 6,250): 5.5, 0.22, 0.25, 4.2 and 0.27 s
    on single calls, then once a minute for eight minutes: 4.7, 4.2, 0.37, 0.32, 0.78, 0.33, 9.8 and 9.6 s. All
    30,267 rows without a filter: 57.6 s. So the listing is not run every minute: the source asks it every
    5 minutes and uses order lines in between (section 2).
  - In that eight-minute watch one piece sold (`#183461`, line 128770): the stock listing and the order-line
    query both showed it on the same one-minute run.
  - The external-warehouse sentence (advance payment, 3 to 5 working days) is in the text of all 656 such
    products and of no other, and the trial index already carried it in `description`. The `EXT` reference
    prefix is therefore not used by any rule.
  - Not measured: whether the stock row and the order line appear in the same instant (the newest line's
    product already had its lowered row when read); a deleted product's stock row; why the listing is
    sometimes thirty times slower.
- 2026-11-26. **The shop side made shop-neutral**, after the owner asked whether PrestaShop was only one
  implementation of something general. It was not quite: the day's rework had put `order_lines_after` and
  `newest_order_line` on `ShopSource` and PrestaShop-shaped cursors into the importer. Now `ShopSource` has five
  methods that name no platform (DS-4), the quick sync works on a `Changes` value with a partial or complete
  stock view and an opaque cursor (section 2, DS-5), and everything about `date_upd`, order lines and stock
  rows is inside the PrestaShop source. The 3-minute second read is gone: the complete stock view every 5
  minutes covers it. Planned public types under the standing yes: `SourceCursor`, `Changes`, `StockView`,
  `StockLevel`. Left as it is on purpose: `MeiliClient` is a concrete type with no interface over "a search
  engine" (D1); replacing the engine means rewriting that module, and the contract keeps the rest unaffected.
  No code existed for any of this (DS-4 has not started), so only this file changed.
- 2026-11-26. **The plan reviewed before DS-4, and the review applied.** The owner's answer to "a review or
  DS-4" was "continue", and the session took the recommended review. An independent reviewer read sections 2
  and 4, DS-4 and DS-5 against the committed code and the probe folder. Verdict: ready after the must-fix
  items; the four layers hold and need no redesign. 8 must-fix and 12 should-fix items. The session checked
  the main claims before applying them:
  - In the code at `0f9d0f7`: the transport sends a bearer token and parses the body before the status
    (`transport.rs:149`, `:156-161`); `DatastoreError` has no shop variant; `StockPatch` needs a count; `search`
    is capped at 1,000 and `update_stock` is a PUT; `ProductFields` is `pub(crate)`.
  - In the export: 4,699 products share the minute 2026-06-30 09:32 and 1,672 one second. The review put the
    nightly job at 41 products in one minute; the export shows 246 (04:11) and 150 (04:10), so its point is
    stronger than stated.
  - In Meilisearch v1.58.0, on two scratch indexes deleted afterwards (`probe\review-check.mjs`): a PUT for an
    unknown id creates a document of the fields sent, and a swap carries the settings. The review's third
    recollection was wrong: `estimatedTotalHits` said 1,500 for 1,500 documents, and the documents endpoint
    pages past 1,000 with an exact total. What stands of that item is that the client has no call for either.
  - `o3.mjs` read the product's own `quantity`, not the stock row, so "the stock row drops with the order
    line" rests on one sale seen at one-minute resolution.

  What changed in this file:
  - **Interface (DS-4a):** the five signatures are written out; stock carries an optional count (Q11); pages
    use a token, report their skips and say when they end; `now` is handed in; dropping repeats moved to the
    importer; `ShopSource: StockCheck`.
  - **Transport and errors (DS-4a):** Basic auth, a null body on a non-JSON error, no redirects, a
    `User-Agent`, time limits, four error variants. DS-4 now depends on DS-3.
  - **The date query (section 2, DS-4c):** a light listing first, a per-second digest of the overlap, a window
    that settles, 500 full records a call. As first written it read the mark's whole minute again on every run.
  - **Order lines:** a line's products are read on two runs; a cursor far behind falls back to a complete view.
    The earlier rework had dropped a second read after 3 minutes; this one is the next run and costs one
    by-id request.
  - **Importer (DS-5a to DS-5c):** three client calls; the full-sync merge as a fourth pure function, with the
    settings applied before the swap; no stock patch for an id the index lacks; the "more than half sold" guard
    on complete views and comparisons; restamping (Q13); the section's code in this crate (Q12); `init` writes
    the keys to `.env` instead of printing them; a lock; `full_sync_at` in UTC, its default moved from 03:00 to
    01:00.
  - **Steps:** DS-4 and DS-5 are three steps each. The made-up-source test moved from DS-4 to DS-5b, where the
    code it drives exists.
  - **Smaller:** the search key is limited to the two public indexes; the comparison lists active ids in one
    request; leftovers of earlier reworks are gone (paging by id, cached brand lookups, `Money` with a
    currency, `update_documents`); "never offered" now says "while the shop answers the live check", which is
    what D11 and layer 4 already said.

  Planned public items under the standing yes, beyond those of the previous entry: `Stock`, `PageToken`,
  `ProductPage`, `Skipped`, `SkipReason`, the request's auth scheme, the four error variants, two `StockPatch`
  constructors, `MemorySource`, the configuration types, three `MeiliClient` calls. `toml` joins the crate's
  dependencies (a workspace dependency already). The trait `StockCheck` was approved in section 5.
  Every item of the review is applied; four rest on a recommended answer the owner has not confirmed (Q11 to
  Q14). Not verified by anyone: reqwest's redirect and timeout defaults; the documents endpoint with a filter;
  PrestaShop without `date=1` and with combinations; how the shop rounds half a crown; section 3's file
  references and DS-6 to DS-9, which the review did not read. No code changed and no build was run.
- 2026-11-26. **DS-4a done** (`61a24c5` on `datastore`), after the owner's "Start DS-4a" and answer (a) to Q11.
  Seven files of `crates/datastore/src`: `shop/mod.rs` and `shop/memory.rs` are new; `transport.rs`,
  `error.rs`, `contract.rs`, `meili.rs` and `lib.rs` changed.
  - Public items added, under the standing yes: `Stock`, `StockLevel`, `StockView`, `PageToken`,
    `SourceCursor`, `SkipReason`, `Skipped`, `ProductPage`, `Changes`, the traits `StockCheck` and
    `ShopSource` (both approved in section 5), `MemorySource`, `AuthScheme`,
    `ReqwestTransport::without_redirects`, `StockPatch::available` and `StockPatch::checked`, the fields
    `Request::scheme` and `SentRequest::scheme`, and four `DatastoreError` variants. No dependency added.
  - Where the code differs from the step as it was written, and the step's text now says so: a body that is
    not JSON becomes null under any status outside 2xx, not only from 400 up, because a redirect's page is not
    JSON either; the transport hands a 3xx back as its status, and turning it into `ShopUnavailable` is left to
    the PrestaShop source (DS-4c), since the transport decides nothing about what a status means.
  - `StockPatch` is now an id and one of two changes, serialized by hand; the two patches DS-2 had serialize to
    the same bytes as before (its golden test is untouched and passes).
  - Tests of DS-2 and DS-3: no assertion removed or changed (`git diff` shows no removed line holding an
    assert). The request built in one transport test gained the new `scheme` field, and one assertion on it
    was added.
  - The real transport is tested against a one-exchange server on 127.0.0.1 inside the test: the Basic header
    (the key as user name, no password), the `User-Agent`, an error page under a 401 arriving as a 401, and a
    301 handed back and not followed.
  - Gates, run in the worktree with `--target-dir C:/Users/Acemagic/cargo-targets/datastore -j 8`:
    ```
    cargo fmt -p ns-datastore -- --check                       exit 0, no output
    cargo clippy -p ns-datastore --all-targets ... -- -D warnings
        Checking ns-datastore v0.1.0
        Finished `dev` profile [unoptimized + debuginfo] target(s) in 8.33s       exit 0
    cargo test -p ns-datastore ...
        running 76 tests
        test result: ok. 76 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.09s
        Running testslive_meili.rs: 0 passed; 0 failed; 1 ignored                 exit 0
    NS_MEILI_KEY=<from the key file> cargo test -p ns-datastore --test live_meili ... -- --ignored
        test the_client_does_against_a_real_service_what_its_unit_tests_say ... ok
        test result: ok. 1 passed; 0 failed; 0 ignored                             exit 0
    ```
    The 76 are 25 of the contract (3 new), 21 of the client, 9 of the transport (5 new), 5 of the interface's
    types and 16 of the in-memory source. The live test was run because the transport under the client changed.
  - Not done here, by the plan: no PrestaShop code, no importer. Not verified: nothing calls `ShopSource` yet
    except its own tests, so whether the interface suits the importer is first shown by DS-5b's end-to-end runs.
- 2026-11-26. **DS-4b started, and two checks against the shop's public pages** (no key; scripts
  `ds4b-half.mjs` and `ds4b-root.mjs` in `probe`). Q14 is taken as answered "hand-written" (see Q14).
  - **Half a crown rounds up.** Four products whose `final_price` ends in `.500000`, read against the
    price in their page's product data (the page's `sku` is the product's reference): 308.5 shows 309
    (two products), 248.5 shows 249, 158.5 shows 159. 248.5 to 249 rules out rounding half to even.
  - **A product whose default category is a root level** (7 active ones, all in category 2, `kategorie`):
    the address built by the rule of section 4, `/kategorie/<id>-<link_rewrite>[-<ean13>].html`, answers 200
    with itself as the canonical address, 2 of 2 tried. Such a product is mapped with an empty category path.
  - Found in the export: of the 5 active products skipped for their category, one has default category 0 and
    four name a category (197, 177) that is not in the category listing. Both are `NoCategory`.
- 2026-11-26. **DS-4b done** (`7cf319a` on `datastore`), on the owner's "continue", read as the go-ahead with
  Q14 answered "hand-written" (see Q14, to be confirmed). Files: `shop/prestashop/{mod.rs,map.rs,text.rs}` and
  `tests/fixtures/prestashop/{products.json,categories.json}` are new; `shop/mod.rs` and `lib.rs` export the
  settings; in `contract.rs` six caps (`NAME_MAX`, `DESCRIPTION_MAX`, `LABEL_MAX`, `FEATURES_MAX`,
  `FEATURE_VALUE_MAX`, `WARRANTY_MAX_MONTHS`) went from private to `pub(crate)`, so the mapping uses the
  contract's own limits; nothing else in that file changed. No test of DS-2 to DS-4a was touched.
  - Public items added, under the standing yes: `PrestaShopSettings` (`url`, `key_env`, `currency`,
    `page_url`, `conditions`, `order_lines`, `stock_list_every`, default 5 minutes), `ConditionGrade` and
    `OrderLines` (`Off` by default, `On`). The mapping itself (`map_product`, `Categories`, `StockRows`) is
    crate-private. No dependency added.
  - **A lint attribute, named here because the owner's rule on lints is strict:** `map` and `text` carry
    `#[cfg_attr(not(test), expect(dead_code, reason = "called by the PrestaShop source of DS-4c"))]`. Outside
    tests nothing calls them until DS-4c, and `-D warnings` would fail on that. No existing lint or setting was
    changed. `expect` fails the build only once nothing in its module is dead any more, so a helper DS-4c
    leaves unused would keep it quietly in place: DS-4c deletes both attributes as an explicit step (and the
    sentence in that file's doc comment that says the same as this one did).
  - Fixtures: nine products cut from the export by `probe\ds4b-fixtures.mjs`, keeping the fields the source will
    name in `display` plus the product's own `quantity` (for the test that it is not used). That removes
    `wholesale_price`, the supplier fields and `location` without a separate rule; a search of both files
    for "wholesale", "supplier" and "location" finds nothing. The brand as an object is written by hand, because no
    product in the saved export has one. The stock rows are written by hand, because DS-1 saved none raw.
  - **The whole export through the Rust mapping** (a throwaway ignored test, not committed, 1.6 s for 5,180
    records, with a stock row of 1 for each and no grades set), compared with DS-1's script output
    (`docs.json`): 5,172 products, 4 skipped as `NoCategory` (22535, 28472, 31118, 161705), 4 inactive and
    absent. Name, reference, price, original price, address, brand, category path and description are equal
    on all 5,172. Parameters are equal on all of them as sets; only the key order differed, which is a sorted map
    here against insertion order there. Warranty differs on 35, all "zárukou N měsíců", which DS-1's expression
    did not read.
  - Gates, run in the worktree with `--target-dir C:/Users/Acemagic/cargo-targets/datastore -j 8` (one build of
    another project was running):
    ```
    cargo fmt -p ns-datastore -- --check                       exit 0, no output
    cargo clippy -p ns-datastore --all-targets ... -- -D warnings
        Checking ns-datastore v0.1.0
        Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.44s        exit 0
    cargo test -p ns-datastore ...
        running 117 tests
        test result: ok. 117 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s
        Running tests\live_meili.rs: 0 passed; 0 failed; 1 ignored                  exit 0
    ```
    The 41 new tests are 4 for the settings, 13 for the text scanner and 24 for the mapping. Each acceptance
    case of the step has its test: price with half a crown, original price, URL with and without EAN,
    category path, parameters, condition, warranty from each of its three places, brand as string, `false`,
    object and null, `NoCategory`, missing fields, an external-warehouse product, own `quantity` against
    the row, a negative row, a combination row, entities, nested tags, an unclosed table and a cap inside a
    multi-byte character.
    The live Meilisearch test was not run: nothing under the client changed.
  - Not verified: the stock rows' real JSON types (numbers or strings; both are read) and an object brand's real
    shape. DS-4c's live test reads both from the shop.
- 2026-11-26. **DS-4c done** (`45fa011` on `datastore`), on the owner's "Start DS-4c". New:
  `shop/prestashop/{query.rs,cursor.rs,source.rs}` and `tests/prestashop_live.rs`; changed: `shop/prestashop/mod.rs`
  (modules, export; **both `expect(dead_code)` attributes of DS-4b and their doc sentence are deleted**),
  `map.rs` (five readers made `pub(crate)`, `StockRows::absorb` and `above_zero`), `shop/mod.rs`, `lib.rs`.
  No test of DS-2 to DS-4b was touched. No dependency added; the one log line is an `eprintln!` with a
  `datastore:` prefix, as `channel-http` logs.
  - Public items added, under the standing yes: `PrestaShopSource` (approved in section 5) with `new`,
    `connect` (a transport that follows no redirect, at the settings' `url`) and `with_live_timeout`
    (default 1.5 s).
  - **Checked against the shop before the code** (`probe\ds4c-probe.mjs`, GET only, statuses, codes and ids
    printed, no body): `orders` answers 401 with JSON `{"errors":[{"code":26,...}]}`, the code a number;
    `filter[date_upd]=>[t]` is strict (asked from the newest row's own time, it returned `[]`); `filter[id]=>[n]`
    on order lines is strict (one line after the second newest); stock rows by id and order lines carry numbers;
    an empty answer is `[]`; a by-id read with the two price fields in `display` and the four `price[...]`
    parameters returns both prices. **Sorting products by `date_upd` (`sort=[date_upd_DESC]&limit=3`) got no
    answer in 120 s**, so the first call finds its mark by look-back (section 2). "Changed since two days ago"
    was 849 rows in 9.2 s that afternoon.
  - The code still drops a row at or below the mark and a line at or below the last id, in case the shop's
    filters are ever not strict.
  - Gates, run in the worktree with `--target-dir C:/Users/Acemagic/cargo-targets/datastore -j 8`:
    ```
    cargo fmt -p ns-datastore -- --check                       exit 0, no output
    cargo clippy -p ns-datastore --all-targets ... -- -D warnings
        Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.91s        exit 0
    cargo test -p ns-datastore ...
        running 151 tests
        test result: ok. 151 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.91s
        Running tests\live_meili.rs: 0 passed; 0 failed; 1 ignored
        Running tests\prestashop_live.rs: 0 passed; 0 failed; 1 ignored         exit 0
    NS_PRESTASHOP_KEY=<from .env> cargo test -p ns-datastore --test prestashop_live ... -- --ignored --nocapture
        start: 6236 rows above zero, 0 products read, in 7.2398393s
        stock_for of 40 ids in 386.2297ms
        products ["1431", "1969"]: 2 mapped, 0 skipped, in 513.311ms
          1431: 3000 minor, original Some(47200), 11 pieces, 0 parameters, condition value mapped: false
          1969: 6000 minor, original Some(18000), 1 pieces, 0 parameters, condition value mapped: false
        changes: 0 written, 0 skipped, 0 gone, view partial of 0, in 210.2575ms
        orders: HTTP 401, code 26
        without www: the shop is unavailable: the shop redirected a request for products (HTTP 301); set `url`
          to the address it redirects to, such as its www host
        test result: ok. 1 passed; 0 failed; 0 ignored                             exit 0
    ```
    The live test ran with a 5 s live-check limit, not 1.5 s, so that a slow spell does not fail it; it
    measured 386 ms for 40 ids. The two current prices (30 and 60 Kč) match the products' pages
    (`probe\ds4c-price.mjs`); the original prices were not re-read from the pages here.
  - The 34 new tests: 4 for the requests, 8 for the cursor (shop time across midnight, month ends, 29 February
    in 2024, 2000 and not 1900; UTC from Unix seconds; FNV-1a's published values; the largest cursor the bounds
    allow fits 8,000 characters; foreign cursors), 5 request shapes and errors against the scripted transport,
    and 17 against a fake shop that answers by resource and filter: paging ends on a short raw page with
    skips, 60 ids a request, the offer join, and every `changes` case of the step's acceptance.
  - Not verified: the quick sync over hours against the real shop (DS-5c's manual run); how the shop answers a
    second read in parts in a real bulk edit; the live check's 1.5 s during one of the shop's slow spells.
- 2026-11-26. **DS-4c, a fix found by review before the report** (`31ce433` on `datastore`):
  - The quick sync's light listing had the step's 10 s. It returns every row after the mark, so it grows
    with a backlog: 849 rows took 9.2 s that afternoon, and the nightly job touches about 720. A failed call
    moves no cursor, so past 10 s every later quick sync would have failed the same way. It now has 60 s.
    **Still a risk, for DS-5c to measure:** the listing's cost with a backlog of a few thousand rows, and
    whether 60 s is enough after a bulk edit of about 5,000 (4,699 products share one minute in the export).
  - With more than 100 products on one run's lines, the reset that asks for a complete view on the next call
    was used up by the same call's own view. The reset now comes after it, and a test shows the next call
    takes the view.
  - Gates:
    ```
    cargo fmt -p ns-datastore -- --check                       exit 0, no output
    cargo clippy -p ns-datastore --all-targets ... -- -D warnings
        Finished `dev` profile [unoptimized + debuginfo] target(s) in 3.64s        exit 0
    cargo test -p ns-datastore ...
        running 152 tests
        test result: ok. 152 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.01s
        live_meili.rs and prestashop_live.rs: 0 passed; 0 failed; 1 ignored each  exit 0
    ```
    The live test was not rerun: no request changed its shape, only one time limit.
- 2026-11-26. **The steps moved to another session.** The owner pasted the DS-4c report into the ns engine
  session that carries the retrieval eval (`RQ-`) and wrote: "can you orchestrate work to finish the other
  session aswell?" That session runs the remaining steps from this file: one builder agent a step, the gates run
  again by the session itself, then the commit. It took the three open review questions on their recommended
  answers, the ones the steps are written on: Q13 (a), Q12 (a), Q14 hand-written. The owner answered none of
  them in words, so each can still be overturned.
- 2026-11-26. **DS-5a done** (`8fc1d65` on `datastore`). Files: `meili.rs` (+598), `sync/mod.rs` (new),
  `sync/decide.rs` (new, 1,108 lines, half of them tests), `lib.rs` (the module, its re-exports, two doc lines).
  - Public items added. In `meili.rs`: `MeiliClient::{fetch_documents, count, create_key}`, `DocumentPage<T>`,
    `KeyAction` (`Search`, `Documents`, `Indexes`, `Settings`, `Swap`, `Tasks`), `IndexPattern` (an exact index
    or a prefix with `*`, which `IndexUid` refuses), `KeyUid`, `CreatedKey` (the key does not show in `Debug`).
    In `sync/decide.rs`: `STATE_FIELDS`, `IndexedStock`, `IndexState`, `KeepSold`, `Force`, `Refusal`,
    `Verdict`, `swap_guard`, `merge` with `Merged` and `MergeCounts`, `compare` with `Comparison` and
    `ComparisonDiff`, `quick` with `QuickWrites` and `ViewOutcome`.
  - Choices the step did not settle (also under the step's "As built"): refusals are outcomes, not
    `DatastoreError` variants; a partial view restamps the unchanged items it names; `merge` takes full
    records; an exported id the listing lacks is written as sold from the export's record and keeps an older
    `gone_at`; of an id exported twice the later copy wins; the quick diff has no `--force`; a refused
    comparison withholds its expired deletions too. The guards use integers only: a swap is refused when
    nothing is offered or `2 * offered < on_offer`, a comparison or complete view when `2 * sold > on_offer`.
  - The live test sits in `meili.rs`'s test module (`live_reads_and_a_key_against_a_real_service`, ignored),
    not in `tests/live_meili.rs`, and reads `NS_MEILI_KEY` and `NS_MEILI_URL` as that file does. Passed against
    v1.58.0 on loopback in 0.47 s: 1,200 documents written; `count` 1,200 without a filter and 1,100 with
    `availability = "in_stock"`; a filtered read of the four state fields gave 1,000 at offset 0 and 100 at
    offset 1,000 with a total of 1,100 on both pages; a created search-only key searched its index and was
    refused a document read. The index and the key were deleted afterwards. **This closes "the documents
    endpoint with a filter" of the handoff's unmeasured list.**
  - Gates, run again by the session after the builder (log `C:\Users\Acemagic\cargo-targets\ds-gates-5a.log`):
    ```
    cargo fmt -p ns-datastore -- --check                                           exit 0
    cargo clippy -p ns-datastore --all-targets --target-dir ... -j 8 -- -D warnings   exit 0
    cargo test -p ns-datastore --target-dir ... -j 8
        test result: ok. 193 passed; 0 failed; 1 ignored (lib; 152 before)
        live_meili.rs and prestashop_live.rs: 0 passed; 0 failed; 1 ignored each   exit 0
    ```
  - Not verified: the cost of restamping about 5,200 items (DS-5c). No agent other than the builder has
    reviewed the decisions yet; a review was started with DS-5b and its result goes in the next entry.
- 2026-11-26. **DS-5a reviewed by an agent that did not write it** (`8fc1d65`, read only; no build). It found no
  input for which `merge`, `compare` or `quick` leaves a sold item on offer beyond the limits the plan accepts
  (a refused comparison, a refused complete view, a `to_fetch` id the shop does not return), none that puts a
  sold item back on offer from a stock reading, none that moves the `gone_at` of an item the index holds as
  sold, none that deletes a kept item or writes to an id the index does not hold. The guards' boundaries match
  the plan (swap: under half refused, exactly half passes; comparison and complete view: over half refused).
  Its findings, and where each goes:
  - **Must fix, handed to the DS-5b builder while it worked:** `IndexPattern::starting_with` appends only `*`,
    so the prefix `shop` gives `shop*`, which also matches another tenant's `shop2_products`; `index_prefix`
    defaults to the bare tenant id, so `init` would have made an import key that can delete or swap another
    tenant's index. The keys are to name exact indexes where section 4 allows, or `<prefix>_*` built by a
    constructor that appends `_*` itself.
  - **Handed to DS-5b as well:** every full read fails on `skipped > 0`, the old index's full records
    included, not only the state read; the swap guard is given what the source returned, not the merged
    count that carried-over old records inflate (an export of empty pages with a working listing would
    otherwise swap in a copy of the old index and repair nothing); state is read only after earlier writes'
    tasks have finished, since paging by offset is stable only then.
  - **For a fix pass on `sync/decide.rs` after DS-5b lands:**
    - the complete-view guard counts what is left on offer after this answer's `gone`, and `gone` has no
      guard: with 1,000 on offer, 400 in `gone` and a view leaving out 300 of the other 600, 700 are marked
      sold in one answer. Taken: the guard weighs `gone` plus the view against what was on offer before
      `gone`. **Open with the owner:** whether `gone` alone needs a guard (a quick sync has no `--force`);
    - an id in both `products` and `gone` of one answer: for an item the index holds as sold, the product
      write puts it on offer and the gone patch marks it sold again, which moves its `gone_at`. Not reachable
      with PrestaShop. Taken: such an id is not written as a product, and the gone patch applies only where
      the index has it on offer;
    - `keep_sold_days = 0` keeps a just-sold item until the next run, where D10 says "0 removes at once";
    - a sold record carried over because it is listed and not exported is counted nowhere and skips the
      expiry check; the unreachable error arm in `read`;
    - missing tests, each a mutation that survives today: merge with an old sold record that is listed and
      not exported (it must stay sold and go to `to_fetch`); one id in both `products` and `gone`; the expiry
      branch for an exported, unlisted, long-sold id; a refused complete view still returning `expired`; the
      guard's denominator.
  - **Noted, no change:** any stock reading turns an `on_order` or `unknown` item into `in_stock` (no source
    emits those values today); with one item on offer a real sale is refused by both guards (it does not
    matter at 5,180 items); PrestaShop's complete view lists the stock rows of inactive products too, so an
    item switched off by hand with pieces left is restamped as confirmed until the next comparison; quick-sync
    writes into the old index during a full sync are lost at the swap (DS-5c's lock makes them one at a time).
  - Not checked by the review: Meilisearch's v1.58.0 documentation (it relied on the live test); the
    `<prefix>_*` pattern against a live service.
- 2026-11-26. **DS-5b done** (`fad65d9` on `datastore`), with the four review findings above applied in it.
  New files: `config.rs` (1,003 lines with tests), `info.rs` (195), `sync/run.rs` (745),
  `sync/run/tests.rs` (1,021; split out of `run.rs` to keep it readable), `bin/ns-datastore.rs` (292).
  Changed: `Cargo.toml` (`toml`, and `tempfile` for tests: both in the workspace already), `Cargo.lock`,
  `error.rs`, `lib.rs`, `sync/mod.rs`, `meili.rs`, `shop/mod.rs` and `shop/prestashop/mod.rs` (the address and
  variable-name checks became crate-visible so `config.rs` uses the same ones; no change in behaviour),
  `docs/datastore-contract.md` (index settings and keys).
  - Public items added: `DatastoreConfig`, `TenantId`, `EnvName`, `InfoIndex`, `TimeOfDay`, `SourceKind`,
    `SourceConfig`, `LiveStockConfig`, `IndexNames`, `Secrets`, `append_env`, `config_dir`, `env_file`,
    `ENV_FILE`, `TENANT_DIR`, `parse_info`, `read_info_dir`, `Importer`, `Outcome<T>`, `Leftover`,
    `CursorUse`, `SyncState`, `RefusalText`, the reports `FullReport`, `CompareReport`, `QuickReport`,
    `InfoReport`, `InitReport`, `StatusReport`, `MeiliClient::delete_documents`, `IndexPattern::of_company`,
    and the error variants `DatastoreError::MissingKey` and `DatastoreError::File`.
    **Removed:** `IndexPattern::starting_with` (public since DS-5a, an hour old, no caller).
  - **One test of DS-5a was changed, made stricter:** the key test built its prefix from `acme_` and called
    `starting_with`; it now builds it from `acme`, calls `of_company`, keeps the assertion on the request body
    (`acme_*`) and adds that the pattern is `acme_*` and is not `acme*`.
  - Choices the step did not settle are in the step's "As built". The ones the owner may want to overturn: keys
    by exact index names instead of `<prefix>_*`; `init` refusing a variable that is set in the environment;
    a refused complete view and a source without changes exiting 0.
  - Gates, run again by the session after the builder (log `C:\Users\Acemagic\cargo-targets\ds-gates-5b.log`):
    ```
    cargo fmt -p ns-datastore -- --check                                           exit 0
    cargo clippy -p ns-datastore --all-targets --target-dir ... -j 8 -- -D warnings   exit 0
    cargo test -p ns-datastore --target-dir ... -j 8
        test result: ok. 233 passed; 0 failed; 1 ignored (lib; 193 before)
        test result: ok. 2 passed (the binary's argument tests)
        live_meili.rs and prestashop_live.rs: 0 passed; 0 failed; 1 ignored each   exit 0
    ns-datastore            -> "no command given", usage, exit 2
    ns-datastore status     -> "--tenant is required", usage, exit 2
    ```
  - Not verified: nothing ran against Meilisearch, the shop or a real `.env`; the binary ran only for its
    usage text. On v1.58.0 the delete-batch endpoint, a swap task read with an exact-name key, and the task
    error codes `index_not_found` and `index_already_exists` are from reading, not from a run (DS-5c).
- 2026-11-26. **The fix pass on `sync/decide.rs` from DS-5a's review** (`cdf5844` on `datastore`), one file.
  - `quick`: the complete-view guard counts this answer's gone ids (numerator: gone marks plus the view's
    marks; denominator: on offer after the products and before the gone). The reviewer's case, 1,000 on offer
    with 400 gone and a view leaving out 300 of the other 600, is now refused. A partial view is never
    refused. `gone` alone still has no guard (open with the owner, see the review entry).
  - `quick`: an id in both `products` and `gone` of one answer is not written as a product; its gone patch is
    made only where the index had it on offer before the answer. Section 2 says "the products are written,
    then the ids gone are marked": read to the letter the product would be written first. Taken as a case
    the section does not cover: gone wins either way, the rule "a sold item is never marked sold again"
    forbids moving `gone_at`, and for an id the index does not hold the letter would leave a sold record
    nobody was ever offered. Not reachable with PrestaShop.
  - `keep_sold_days = 0` removes at once (D10); with one day or more nothing changes.
  - `merge`: a sold old record that is listed and not exported is counted in `sold_kept` and not carried past
    the retention; a `handled` set keeps the last loop from seeing an id an earlier loop dropped (an expired
    exported id was counted twice in `sold_dropped`). `read`: the unreachable arm removed.
  - 14 tests added, among them the mutations the review named: `a_listing_alone_never_puts_a_sold_item_on_offer`,
    `an_exported_id_not_listed_whose_old_record_expired_is_dropped`,
    `a_refused_complete_view_still_returns_the_expired_items`, three for an id in both lists, four at zero days.
    The builder disabled two of the fixed branches to see their tests fail, and restored them.
  - **One existing assertion changed, with the owner's yes.** The owner, asked whether the two expected numbers
    of `a_complete_view_marking_more_than_half_sold_is_refused_and_the_products_still_go_in` may change:
    "Update the test". It expected the refusal to report 4 of 4; with the gone id counted it reports 5 of 5.
    The rest of the test is unchanged.
  - Gates, run by the session (log `C:\Users\Acemagic\cargo-targets\ds-gates-5a-fixes.log`): fmt exit 0;
    clippy `-p ns-datastore --all-targets ... -- -D warnings` exit 0; `cargo test -p ns-datastore`: 247 passed,
    0 failed, 1 ignored in the lib (233 before), 2 in the binary.
  - Not verified: no end-to-end importer test runs with zero days; at zero days `quick` and `compare` still
    send the sold patch for an item they then delete (one write too many, harmless).
- 2026-11-26. **DS-5c: the code is in (`d7fb907`), the step is open.** The owner asked for a hand-over to a
  fresh session while the step was being built, so the builder was told to leave out the manual run. Nothing
  was sent to the shop, `init` was not run for `repasovnik`, the run folder was not made, and Meilisearch
  holds no index and only its four default keys.
  - New files: `lock.rs` (98 lines), `sync/watch.rs` (518), `tests/live_sync.rs` (369), `tests/writer_lock.rs`
    (74). Changed: `bin/ns-datastore.rs`, `error.rs`, `lib.rs`, `sync/mod.rs`, `sync/run.rs`. No dependency added.
  - Public items added: `lock_path`, `LOCK_SUFFIX`, `WriterLock`, `LastRuns`, `Layer`, `Next`, `Schedule`,
    `Watch`, `Importer::state`, `DatastoreError::LockHeld`.
  - **The blocker** is in the step's "Open" paragraph: the exact-name import key gets 404 `task_not_found` for
    the swap task, so a full sync and `sync-info` cannot finish. Also answered by the live test: delete-batch
    works (an expired sold item was deleted by id); creating an index that exists and deleting one that does
    not are accepted and then fail as tasks with `index_already_exists` and `index_not_found`, as the code
    expects; the import key creating an index outside its names is refused with `invalid_api_key`. Not
    reached: a search with the exact-name search key (the test stops before it).
  - **One existing test entry changed:** `usage_mistakes_are_refused` listed `watch <flags>` as a usage
    mistake. `watch` is a command now, so the entry is `watch --full <flags>`, still a mistake; the valid case
    is the new test `watch_parses_and_takes_no_flags`. The owner was told in the report, not asked first.
  - Gates, run again by the session (log `C:\Users\Acemagic\cargo-targets\ds-gates-5c-part1.log`): fmt exit 0;
    clippy `-p ns-datastore --all-targets ... -- -D warnings` exit 0; `cargo test -p ns-datastore`: 259 passed,
    0 failed, 1 ignored in the lib (247 before), 3 in the binary, 1 in `writer_lock`; `live_meili`,
    `live_sync` and `prestashop_live` ignored. **`live_sync` is red when run** (`-- --ignored`), at the full
    sync, for the reason above.
  - Left of the step: the decision on the swap, `live_sync` green, and the whole manual run on the shop.
- 2026-11-26, night. **The swap decision: the owner, asked, chose (a): "Keep exact names".** A fresh session
  took the work over (hand-over note `ns-engine-handoff-2026-11-26.md`), checked the state against the disk
  (both worktrees clean, Meilisearch v1.58.0 with no index and four default keys) and put options (a) and (b)
  to the owner. The question said that (a) makes two existing tests' expected request lists longer (the full
  sync's and `sync_info_replaces_the_info_index_through_a_swap`, both in `sync/run/tests.rs`) and that choosing
  (a) is a yes to that too; no assertion is removed.
  - **(c) is closed.** Read in Meilisearch's source at tag v1.58.0 (`index-scheduler/src/queue/tasks.rs`,
    `meilisearch-auth/src/lib.rs`): a key whose index list does not hold `*` has every task of a kind that
    belongs to no single index taken out of its reads. Then probed on the local service with throwaway
    indexes (`nsprobe…`, deleted afterwards; 0 indexes and 4 keys left): a key scoped to `<prefix>_*` gets the
    same 404 `task_not_found` for the swap task as the exact-name key, and the task lists (`?uids=`,
    `?types=indexSwap`) come back empty for both.
  - **What an exact-name key can read to confirm a swap** (the same probe, v1.58.0):
    - after a swap that succeeded, every earlier task of `<prefix>_products_next` (its creation, its settings,
      its document writes) reads back with `indexUid` `<prefix>_products`, and the old index's tasks read
      back as `_next`; `GET /tasks/{uid}` answers 200 for them before and after;
    - `createdAt` of `GET /indexes/{uid}` travels with the data as well (the two values change places);
    - the marker had flipped 24 ms after the swap was sent, and a document read from `<prefix>_products`
      right after the flip was the new one;
    - a swap that fails (the `_next` index missing: accepted with 202, the task fails `index_not_found`)
      leaves the marker as it was.
  - So the build is: send the swap, then poll a task of this run's `_next` index until its `indexUid` is the
    live name; only then delete `_next` and store the state. When the wait runs out the sync fails, deletes
    nothing and stores no state. No later "sentinel" task is used: Meilisearch may batch a later task of an
    index with an earlier one of the same index, so its order against the swap is not a promise.
- 2026-11-26, 20:30 UTC. **DS-5c part 2 is built and NOT committed; it waits on the owner for two test lines.**
  A builder made the change in the `datastore` worktree (uncommitted on `d7fb907`): `MeiliClient::task_index`
  (new, public), `DatastoreError::SwapUnconfirmed { task, index }` (new variant), a private
  `Importer::confirm_swap` used by `full_sync` and `sync_info`, with the settings task of this run's `_next`
  index as the marker; `POLL_FIRST` and `POLL_MAX` are `pub(crate)` now. Eight new tests.
  - Gates run by the session (log `C:\Users\Acemagic\cargo-targets\ds-gates-5c-part2.log`): fmt exit 0; clippy
    exit 0; **`live_sync` green when run** (`ANSWER swap: the exact-name import key saw the swap through the
    settings task of _products_next and finished the full sync`; 1 passed; 0 indexes and 4 keys left);
    `cargo test -p ns-datastore --no-fail-fast`: lib **265 passed, 2 failed**, 1 ignored; binary 3; `writer_lock` 1.
  - **The two red tests** are existing ones: `a_full_sync_with_no_leftover_and_a_source_without_changes` and
    `a_full_sync_keeps_a_stored_cursor_and_records_the_skips` (`sync/run/tests.rs`). Each scripts the swap's
    answer as a plain task (`.task()`), which the new marker read cannot use. The change each needs is one
    line of the scripted reply, `.task()` to `.swap(&["acme_products"])`, the same line the builder changed in
    the two tests the owner had agreed to; no assertion changes. The owner had been told of two tests, not
    four, so this is asked, not done: the edit was refused by the permission check and was not forced.
  - The agreed two: in `a_first_full_sync_end_to_end_deletes_a_leftover_next` and
    `sync_info_replaces_the_info_index_through_a_swap` one `.task()` each became `.swap(&[...])`. Their
    expected request lists did not have to grow after all (the lists leave out task reads).
  - Behaviour to know: a swap that fails as a task is no longer reported at once; the key cannot see it, so it
    shows after the 600 s wait as `SwapUnconfirmed`, with nothing deleted and no state stored.
  - **The manual run was started on this uncommitted tree** (the binary does not depend on the two test
    lines): run folder `C:\Users\Acemagic\meilisearch\run`, `init` at 20:26 UTC (indexes `repasovnik_products`,
    `_info`, `_sync`; keys by exact names), `sync --full` started 20:26:54 UTC. The config maps seven of the
    shop's eight condition values: the builder's three, and four more read from the saved export by this
    session without the owner's word (`new_with_defects`, `refurbished`, `used`, `damaged`, each with its own
    label on 30 to 160 products and 12 months); `new_damaged_box` has no label of its own and stays unmapped.
- 2026-11-26, 20:45 UTC. **DS-5c part 2 committed: `c144f6b`.** The owner, asked about the two further
  tests: "Yes, change them". In `a_full_sync_with_no_leftover_and_a_source_without_changes` and
  `a_full_sync_keeps_a_stored_cursor_and_records_the_skips` the scripted answer to the swap is now
  `.swap(&["acme_products"])`. Across the commit, the only lines removed from tests are those four `.task()`
  script lines and three wording lines of `tests/live_sync.rs` (two comments, one `println!`); no assertion
  was removed or changed, and the non-test changes add no `unwrap`, `expect` or `panic!`.
  - Gates on the committed tree (log `ds-gates-5c-part2.log`, second block): fmt exit 0; clippy
    `-p ns-datastore --all-targets ... -- -D warnings` exit 0; `cargo test -p ns-datastore`: **267 passed,
    0 failed, 1 ignored** in the lib (259 before), 3 in the binary, 1 in `writer_lock`. `live_sync` was run
    green at 20:25 UTC on the same non-test code (the two lines changed since are unit-test script lines).
  - Public items added: `MeiliClient::task_index`, `DatastoreError::SwapUnconfirmed`.
  - Not verified: `sync-info` was not run against the live service (its swap goes through the same
    `confirm_swap` and has scripted tests); the 600 s time-out path was tested with the limit at zero only.
- 2026-11-26, 20:55 UTC. **DS-5c: done. The manual run on the shop is recorded in the step** (20:26:54 to
  20:51:49 UTC, GET only, nothing failed): full sync 152 s for 5,156 products with 8 skipped (`no_category`),
  comparison 56 s, 21 quick syncs in 20 minutes (17 partial views at 248 to 547 ms, 4 complete views at 5.4 to
  15.1 s), a restamp of every item searchable after 0.17 to 0.19 s. Gates of the step: the entry above
  (`c144f6b`). Outputs are in the run folder (`full.out`, `compare.out`, `watch.log`, the `.time` files).
  - Not seen or not measured, in the step's own list: a sale, the live check during a slow listing,
    `sync-info`, a second full sync over a filled index, a `watch` reaching its comparison or full sync.
  - Unit-test gates ran once during the watch (20:44:03 to 20:44:14 UTC, between two quick syncs); nothing
    else was built while it ran.
  - A survey of the PC's memory the same evening (the owner asked for it) found about 6.5 GB in the kernel's
    pools and three orphaned `find.exe` of an exited session of another project holding about 20 million
    handles; the session was not permitted to stop them and gave the owner the command. `RQ-3` waits on that.
- 2026-11-26, 20:55 UTC. **Found before DS-6: `get_product(id)` cannot reach an item with today's settings
  and key.** Tried on `repasovnik_products` with the search key `init` made: a search with the filter
  `id = <id>` is refused (`invalid_search_filter`; `id` is not in the filterable list of section 4), reading
  the document by id is refused (403; the key has only the `search` action), and the id as the query text
  finds nothing (`id` is not searchable). Put to the owner with a recommendation: (1) add `id` to the
  products index's filterable fields (code, contract document, section 4; reaches a live index with the
  next `init` or full sync; one existing test pins the exact list in `meili.rs` and gets one entry longer), or
  (2) give the search key a document-read action (changes `init`'s key test, made stricter in DS-5a). DS-6
  starts on the owner's answer.
- 2026-11-26, 21:10 UTC. **DS-5c reviewed by an agent that did not write it** (`cdf5844..c144f6b`; it ran the
  lib tests and `writer_lock`: 267 passed and 1 passed). Must-fix: none. It found the swap path clean:
  `_next` cannot be deleted nor the state stored unless the marker read as the live name, an older queued
  swap cannot move this run's marker, and no request is retried. It took Meilisearch's task ordering from
  memory and from the live run, not from a test here.
  - Should-fix, given to a builder as a fix pass with its own commit (next entry): (1) a clock stepped
    backwards, or state times from a fast clock, leave every layer not due until the clock catches up;
    (2) `Watch::run` itself has no test, so a failed run waiting its interval rests on the order of two lines.
  - Also in the fix pass, from its notes: (3) `create` accepts `index_already_exists` for `_next` right after
    its deletion, which can only mean a second writer (the lock is per config folder, so two configs with one
    prefix in two folders have two locks); going on would swap in a mix of two builds.
  - Notes kept, not fixed:
    - a `watch` started shortly before the slot after a missed night runs two full syncs a few minutes apart;
    - a swap that fails as a task holds `watch` in the 600 s wait, with no quick sync meanwhile;
    - one failed read of the marker ends that full sync, and under `watch` the next one is a night later;
    - `watch` exits 1 when the state does not read at start, so whatever starts it at boot must retry;
    - `watch` holds the lock, so `sync-info`, `init` and a forced full sync need it stopped first (DS-7's
      example config and README should say so);
    - `LOCK_SUFFIX`, `LastRuns`, `Layer`, `Next` and `WriterLock::path` are exported and unused outside the crate.
  - **One acceptance item of DS-5c is not met and the heading says so now:** the live check's timing during a
    slow stock listing. It moves to DS-8's manual run, where the tools call the live check for real.
- 2026-11-26, 21:15 UTC. **The fix pass from DS-5c's review is committed: `d23c1b4`** (three files:
  `sync/watch.rs`, `sync/run.rs`, `sync/run/tests.rs`).
  - (1) `LastRuns::not_after(now)` (new, public) moves a last start later than `now` back to `now` and keeps
    it; `watch` calls it every turn, so a layer is due one interval after a backward step was noticed.
  - (2) One turn of the loop is the private `Watch::turn`; `Watch::run` keeps its signature and log lines.
    Six new tests of the loop and of the clock fix. The builder made each of the reviewer's four mistakes in
    turn (recording only successful runs, recording the due time, a `?` on a run's result, dropping the state
    check at start) and each turned a test red.
  - (3) `full_sync` and `sync_info` create `_next` through the private `create_next`, which lets
    `index_already_exists` through as `TaskFailed`; `init` still accepts an existing index. Two new tests.
  - No assertion of an existing test changed. Thirteen helpers of `sync/run/tests.rs` and its `mod tests`
    line became `pub(crate)` / `pub(super)` so that `watch.rs`'s tests can use them.
  - Gates, run again by the session (log `C:\Users\Acemagic\cargo-targets\ds-gates-5c-review-fixes.log`): fmt
    exit 0; clippy `-p ns-datastore --all-targets ... -- -D warnings` exit 0; `cargo test -p ns-datastore`:
    **275 passed, 0 failed, 1 ignored** in the lib (267 before), 3 in the binary, 1 in `writer_lock`;
    `live_sync` green when run; the three `repasovnik_*` indexes and 6 keys untouched.
  - Not verified: the "already exists" case against the live service (it needs a second writer); `watch`
    was not run again against the shop after this commit.
- 2026-11-30. **The owner's answers, in the architecture-cleanup session.** (1) DS-6: `id` becomes a filterable
  field of the products index (option 1 of the 20:55 entry): the chatbot's key stays search-only; the test in
  `meili.rs` that pins the filterable list grows by one entry, approved with the option. The live index gets it at
  the next `init` or full sync, which is left to DS-8 because Q6 (request load on the shop) is still open.
  (2) This plan is committed on `datastore`. (3) Since 30 Nov `main` has one gate, `node scripts/verify.mjs`
  (workspace fmt per package, clippy `-D warnings`, tests, `scripts/check-deps.mjs`, the lint-debt ratchet) and
  denies `unwrap`, `expect`, `panic` and `unsafe` (`docs/plans/2026-11-30-architecture-cleanup.md`); this branch
  is brought up to `main` and under that gate before DS-6.
- 2026-11-30. **DS-6 done: `d2680c7`** (one commit on `datastore`; seven files: `crates/datastore/{Cargo.toml,
  src/lib.rs,src/meili.rs,src/tools.rs,src/tools/tests.rs}`, `docs/datastore-contract.md`, `Cargo.lock`).
  - `id` is the last filterable field of the products index (code, contract document, section 4). The test that
    pins the list (`settings_carry_the_contract_field_lists`) grew by that one entry, as approved; no other
    assertion changed. The live index does not have it yet: `init` or a full sync brings it, at DS-8.
  - `tools.rs`: `Catalogue` holds the search client, the two indexes, the optional live check (`None` when no shop
    key), its limit (1.5 s) and a clock; `into_tools` gives the three tools sharing it behind one `Arc`. All Pure,
    all `Trust::External`. `search_products` filters `availability != "sold_out"` (on offer, as
    `IndexedStock::is_on_offer`), prices whole units times 100 (a `shortcut:` comment: every currency is taken to
    have 100 minor units), `category` and `condition` as exact values; limit 5, capped at 8. Hits the shop calls
    `Gone` are left out and counted; a live count replaces the index's; a missing, failing (`NotSupported`,
    `ShopUnavailable`) or slow check adds a line with the age of the oldest reading shown. Whole hits within
    1,100 characters. Nothing on offer: a second search on `availability = "sold_out"` with the same query and
    filters, limit 2, listed with the day they went; when the live check removes every hit, those are listed as
    sold today. `get_product` searches `id = "<id>"` with the search key, shows sold items marked sold, and
    beyond 2,000 characters keeps whole lines and stores the full text as an artifact (as `http_tool`).
    `search_info`: 3 entries, an excerpt of 40 words of `text`, `kind` checked against the four kinds. Bad
    arguments are `ToolError` kind `args`; a Meilisearch failure is `datastore_unavailable`; a shop failure
    never is.
  - New public items: `Catalogue` (`new`, `with_live_limit`, `with_clock`, `into_tools`), `SearchProducts`,
    `GetProduct`, `SearchInfo` (each `new(Arc<Catalogue>)`), `LIVE_CHECK_LIMIT`, `Filter::is_not`.
  - Gate: `node scripts/verify.mjs` "all steps passed in 117s" (fmt per package, check-deps, lint-debt
    ratchet 13 of 13, clippy `-D warnings`, workspace tests 1,341 passed, 0 failed, 5 ignored; ns-datastore lib
    299 passed, 1 ignored, 275 before).
  - Not done or not verified: nothing ran against the live Meilisearch or the shop (no `init`, no sync). Choices
    DS-6's text leaves open, taken here: `get_product`'s 2,000-character summary, `search_info`'s 3 entries and
    40-word excerpt, and a hit longer than 1,100 characters by itself (a URL near 2,000 bytes) shown as "0 shown".
    The row in `docs/plans/README.md` lives in the main checkout and was not touched.
- 2026-11-30. **Paused at the owner's word after DS-6.** Not done yet, in this order when work resumes: (1) a
  review of DS-6 (`d2680c7`) by an agent that did not write it; (2) DS-7; (3) the `docs/plans/README.md` row in
  the main checkout. The builder's open choices are in its log entry above (the 1,100-character cap shows about two
  hits of five; `get_product`'s 2,000-character summary; `search_info`'s 3 entries).
- 2026-12-01. **DS-6 reviewed by a second agent and the review applied** (`e9b7aa4`). Must-fix: `get_product`'s
  summary cap was 2,000 against D7's 1,100; the engine clips every tool result at 1,200, so a typical item (about
  1,900 characters) came back cut mid-word and a larger one's artifact line was never seen. Now 1,100. Should-fix:
  when every fetched hit has just sold but the service counts more, the answer says more may match. Nit applied: an
  unreadable match is reported as unreadable, not missing. Left: a live answer without a count shows the index's
  count as checked just now (no source gives that today); a rejected or unauthorised request reads as an outage, so
  **the live index needs `init` or a full sync (which makes `id` filterable) before DS-7's tools are used against
  it**, or every `get_product` looks like an outage. The builder's open choices: the 1,100 search cap (about two
  hits of five) and `search_info`'s three entries are fine; the 2,000 detail cap was not. Three new tests, no
  existing assertion changed. Verify: all steps passed in 111s. Next: DS-7, whose plan waits on the owner's yes.
- 2026-12-01. **DS-7 done** (one commit on `datastore`, the owner's "yes, start DS-7" of the same day; ten files:
  `app/{Cargo.toml,src/config.rs,src/factory.rs,src/tenant.rs}`, `config.example.toml`,
  `crates/datastore/src/{config.rs,tools.rs,tools/tests.rs}`, `Cargo.lock`, this file).
  - **Reading.** `AppConfig` gains `datastore: Option<nsdatastore::DatastoreConfig>`, `#[serde(skip)]` like
    `resolved_flow`: serde never reads the section. `tenant::load_base` and `tenant::load_overlay` fill it through
    `DatastoreConfig::from_texts_if_present(base, overlay, tenant)` (Q12), so the overlay rule is the datastore's
    copy of `tenant.rs`'s; the company id is the default prefix. A section that does not check stops that company
    (`TenantError::Datastore`, naming the tenant and the field). A company id that is not a valid `TenantId` is
    refused only when the company has the section.
  - **Tools.** `build_tools` (when `cfg.datastore` is set) reads keys through `Secrets::from_process` on `./.env`
    (the file `main` already loads; environment first) and hands a `ReqwestTransport` to the new
    `factory::datastore_tools(ds, secrets, transport)`: `Catalogue::from_config`, then `health()`; a failure there
    prints two `datastore:` lines and the three tools stay registered. A key set nowhere (the search key, or the
    live stock key) is `StartupError::Config("[datastore] the key variable X is set neither ...")`.
  - **Live check.** On only with `[datastore.live_stock]` (choice: absent means off, as the acceptance's "live
    stock on and off" reads; Q10's one shop key is then written as that section's `key_env`). It is a
    `PrestaShopSource` at the section's `url`, with the source's currency and page address carried over.
  - **Router.** `AppConfig::datastore_router_note()` gives the one line when `[datastore]` is there and
    `[router] enabled = true`; `build_engine` prints it to stderr after `build_tools`.
  - **Example.** `config.example.toml` has the section commented out (as `[pointer]`), repasovnik.cz with
    `order_lines = true`, its seven condition grades, an optional live stock section, the persona sentence for
    single pieces, and the router note in `[router]`.
  - **New public items** in `crates/datastore`: `DatastoreConfig::from_texts_if_present`,
    `DatastoreConfig::live_check`, `Catalogue::from_config`, `Catalogue::health`. In `app` (crate-private):
    `AppConfig::datastore`, `AppConfig::datastore_router_note`, `DATASTORE_ROUTER_NOTE`, `TenantError::Datastore`,
    `factory::datastore_tools`. No dependency new to the workspace (`ns-datastore` is new to `app`, as approved).
  - **Tests added (15).** ns-datastore: `an_optional_reader_gets_none_without_the_section_and_the_same_checks_with_it`,
    `the_live_check_is_off_without_its_section_and_needs_its_key_with_it`,
    `from_config_reads_with_the_search_key_on_the_companys_indexes`,
    `from_config_without_the_search_key_names_its_variable`. ns-app `tenant.rs` (config parse):
    `a_datastore_section_in_the_base_is_read_with_the_company_id_as_its_prefix` (present),
    `no_datastore_section_means_no_catalogue` (absent), `the_tenant_overlay_wins_over_the_base_datastore`,
    `a_datastore_only_in_one_overlay_reaches_that_company_alone`, `live_stock_is_off_unless_its_section_is_there`
    (on and off), `a_datastore_section_that_does_not_check_stops_the_company_by_name`. ns-app `factory.rs`:
    `a_datastore_whose_key_is_set_nowhere_stops_startup_naming_the_variable` (the startup test),
    `build_tools_registers_the_three_catalogue_tools_even_when_the_service_is_down` (127.0.0.1:1, the warning),
    `the_catalogue_tools_search_the_tenants_own_indexes` (scripted transport: `/indexes/acme_products/search`,
    `/indexes/acme_info/search`), `the_router_note_is_printed_only_for_a_catalogue_behind_the_router`; `config.rs`:
    `config_example_datastore_section_checks_once_uncommented` (the commented example block, uncommented, passes
    `DatastoreConfig::from_texts`; prose inside the block is written `## ` so that it stays a comment). No existing
    assertion changed.
  - Gate: `node scripts/verify.mjs` "verify: all steps passed in 49s." (fmt per package, check-deps, lint-debt
    ratchet 13 of 13, clippy `-D warnings`, workspace tests 1,359 passed, 0 failed, 5 ignored; ns-datastore lib 306,
    ns-app 247).
  - Not done or not verified: nothing ran against the live Meilisearch or the shop; no `ns-app` was started by
    hand. **Open choice for the owner:** an absent `[datastore.live_stock]` turns the live check off; the plan does
    not say whether it should fall back to `[datastore.source]`'s shop and key (Q10 reads either way). The example
    therefore shows the section as part of repasovnik.cz's setup. The `build_tools` test checks the three names, the
    `datastore_tools` test the prefix; the missing-key test runs `build_tools`, not `build_engine`. In `serve` the
    router line prints once per tenant without naming it. The one-shot `ns-app evolve` builds tools from the bare `config.toml` (as it does for `resolved_flow`),
    so it registers no catalogue tools (nor does `budget`). The settings page (`app/src/admin`) does not list the section's key
    variables among the secrets it shows (outside DS-7's files). The health probe waits up to 3 s for a service
    that drops packets. The live index still needs `init` or a full sync (for `id` filterable) before DS-8.
- 2026-12-01. **The owner's answer on the live check: "Fall back to shop".** Without `[datastore.live_stock]` the
  chatbot's live check now reads the `[datastore.source]` shop with that section's own settings and key
  (`DatastoreConfig::live_check`, which now returns the check itself, not an `Option`; `Catalogue::from_config`
  passes it on). So the chatbot needs the shop key whenever `[datastore]` is present: a key set nowhere stops
  startup naming it. With the section, its own address and key are used, as before. Tests: DS-7's
  `the_live_check_is_off_without_its_section_and_needs_its_key_with_it` pinned the old choice; it is replaced by
  `the_live_check_falls_back_to_the_source_shop_and_needs_the_key_it_reads_with` (the fallback needs the source's
  key; with the section, the source's key alone is not enough). Three DS-7 fixtures gained the shop key in their
  secrets (`from_config_reads_with_the_search_key_on_the_companys_indexes`, which now also shows the index is read
  with the search key and never the shop's; the two `build_tools` and `datastore_tools` tests in `factory.rs`); no
  assertion of theirs changed. `live_stock_is_off_unless_its_section_is_there` (`tenant.rs`) still passes, because
  it checks the parsed field, but its name now reads wrong. The example's comment on the section says the same.
- 2026-12-01. **DS-7 reviewed and the review applied** (review of `8b90a4b..9e4aea0`; findings 1, 3, 4 and 8).
  - Fixed, 1: two companies on one index prefix (usually an `index_prefix` in the base, which every overlay that
    leaves it out keeps) are refused in `load_set`, beside `check_private_paths`, by `check_index_prefixes`:
    `TenantError::IndexPrefixClash` names both tenants and the prefix. The example says: with `tenants/`, do not
    set `index_prefix` in the base; with no `tenants/`, the tenant id is `local`.
  - Fixed, 3: the startup probe is now `MeiliClient::probe` / `Catalogue::probe` (replacing DS-7's
    `Catalogue::health`): `POST /indexes/<prefix>_products/search` with `{"q": "", "limit": 0}` and the search key,
    3 s at most, so a refused key and a missing index or wrong prefix warn too. Still a warning; the tools stay
    registered.
  - Fixed, 4: `DatastoreConfig::live_target` (crate-private) returns the live check's settings and key variable;
    `live_check` reads the key and connects.
  - Fixed, 8: `live_stock_is_off_unless_its_section_is_there` renamed
    `the_parsed_live_stock_is_none_without_its_section`; assertions unchanged.
  - Tests added: `two_companies_on_one_index_prefix_are_refused_naming_both` (`tenant.rs`),
    `a_probe_searches_the_index_for_no_hits_and_names_a_refused_key_or_a_missing_index` (`meili.rs`),
    `the_live_check_asks_the_live_stock_shop_with_its_key_else_the_source_shop_with_its_own` (`config.rs`),
    `from_config_without_the_shop_key_names_its_variable` (`tools/tests.rs`). Changed, only where the probe's request
    changed (both DS-7's own): `from_config_reads_with_the_search_key_on_the_companys_indexes` and
    `the_catalogue_tools_search_the_tenants_own_indexes` script a search reply instead of `/health` and assert the
    first request is the `limit: 0` search of the products index. No test from before `8b90a4b` changed.
  - Left: 2 (check the datastore keys before the bind in `serve_shard`) touches `serve.rs`, outside DS-7's files,
    and waits on the owner; until then a missing key in `serve` shows at the company's first message. 5 (probe per
    build in `serve`), 6 (router note per build, without the tenant), 7 (`info = false` unused) and 9 (plans
    index entry) not done in this pass.
  - Gate: `node scripts/verify.mjs` "verify: all steps passed in 29s." (fmt per package, check-deps, lint-debt
    ratchet 13 of 13, clippy `-D warnings`, workspace tests ok; ns-datastore lib 309 passed, ns-app 248 passed).
- 2026-12-01. **DS-7 review finding 2, on the owner's "Yes, add it"** (`app/src/serve.rs` is outside DS-7's files,
  so it waited for that yes). `serve` now checks every company's catalogue keys before the bind, right after the
  WhatsApp accounts (`factory::shard_platforms`): `factory::shard_datastore_keys` reads the search key and builds
  the live check (`DatastoreConfig::live_check`, which reads the shop key and sends nothing) for each company with
  `[datastore]`, and refuses startup naming the company and the variable. Before, `serve` built a company's engine
  at its first message, so a missing key quarantined that company and its customer got no reply.
  `factory::datastore_secrets` is the one place both this check and `build_tools` read the keys from (environment,
  then `.env` in the run folder). Test: `serve_refuses_a_company_whose_catalogue_keys_are_missing_before_the_bind`
  (no keys: names acme and the search key; search key only: names the shop key; both: passes; a company without
  `[datastore]` needs none). No existing test changed. Not run: `ns-app serve` by hand.
- 2026-12-02. **Merged into main**, on the owner's "merge them". Two conflicts, each an addition beside another one:
  `tenant::load_base`, which now resolves the company's own flows (flow switching) and then `[datastore]`, and
  `config.example.toml`, where the hosted-encoder `[recall]` example sits beside the `[datastore]` one. Without a
  `[datastore]` section nothing changes: no tools are registered, and `serve`'s key check skips every company that
  has no such section. The test chat's `tenant::company_config` does not resolve `[datastore]`, so the editor's test
  chat runs without the catalogue tools. Left: DS-8 (needs Q3, and an `init` or full sync of the live index first),
  Q2, Q3, Q5 to Q7, and confirming Q12 to Q14.
- 2026-12-02. **DS-8, first half (the scripted tests), on the owner's "Yes, write DS-8 tests"**, on branch
  `ds-8-tests`. One new file, `app/tests/datastore.rs`, with no new public item or dependency. It runs the real
  engine with the three real tools of the company `acme`; `ScriptedTransport` stands in for Meilisearch, and a shop
  defined in the file stands in for the live check (its stock can change between turns).
  - `the_live_check_drops_a_sold_hit_and_a_reply_quoting_the_other_is_grounded`: two hits, and the shop says one
    has sold. The model is shown only the other (with "1 more matched but the shop says they have just sold"); the
    reply quotes its price, 4404 CZK, and nothing is flagged.
  - `a_reply_quoting_the_price_of_the_sold_hit_is_flagged`: the control for the test above. A reply quoting the
    sold hit's 1299 CZK is flagged with exactly `["1299"]`, so the grounding check does read the tool output and
    the sold hit never reached the model.
  - `an_item_sold_between_the_search_and_the_question_is_reported_sold`: turn 1's search shows the item with 1
    piece; the shop sells it; in turn 2, `get_product` asks the shop again and says
    "Status: SOLD, not available: the shop says so, checked just now."
  - Reviewed by a second agent: no material findings. Merged into main on 2 Dec (fast-forward), on the owner’s "Yes, merge it".
  - Left for DS-8: the manual run in the REPL against the real index and a real model, with ten DS-1 questions and
    one item marked sold between the search and the question. It needs Q3 (which model replaces Ollama) and an
    `init` or full sync of the live index first (the index dates from 26 Nov).
