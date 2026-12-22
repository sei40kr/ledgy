# Household apportionment is one year-end transfer under a derived ID

家事按分 books the household share of each apportioned expense once a fiscal year, as one transfer dated the year's last day, instead of splitting each transaction as it is recorded. Recorded transactions never change, and one run recomputes the whole year from the monthly summaries. The transfer's balance excludes the transfer itself, so running it again converges: it revises the transfer, writes nothing when it matches, or soft-deletes it when nothing is left to transfer.

The transfer's ID is a UUID v5 of the fiscal year ID and a generation number, so two concurrent first runs race on the same `attribute_not_exists` put and every later run finds the transfer without a pointer item. A deleted transaction never comes back, so once a transfer is deleted the next one takes the next generation. Each business share is its own item, written with a condition check of the fiscal year, so members setting different account titles never contend and no share changes once the year is closed.

## Considered Options

- Splitting each transaction at recording time: every recorded transaction would carry a derived line, and changing a share would rewrite every transaction of the year.
- Recording the transfer's ID on a per-year item: the first write would need one more conditioned action in the transaction write, and the write path would carry a second kind of item.
- One fixed ID per year with the transfer revived after a deletion: a revision would have to record what it did, since the history can no longer tell a deletion from an update.
