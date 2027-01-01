# Every write that touches a split expense rebooks the household apportionment

The household part of an expense is computed from its balance over the fiscal year, so every transaction of that expense changes it. Ledgy rebooks the year's one system transaction in the same `TransactWriteItems` as the transaction or the household apportionment that changes it. A member never books it by hand, and a year cannot be closed on an outdated one.

The cost falls on writes that touch an expense. Each one checks that the year's business shares are those it read, even when the expense has none, because another request may set one before the write lands. Writes to split expenses of the same year conflict with each other, whatever their months, and retry.

## Rules and their sources

- Only the part clearly separated as necessary for the business is deductible (所得税法 45条; タックスアンサー No.2210). How to find the share is the member's to judge. https://www.nta.go.jp/taxes/shiraberu/taxanswer/shotoku/2210.htm
- Rounding: the share applies to the year's total of each expense, and a fraction of a yen counts as business. No general rule was found. This follows the 国税庁's example for 住宅宿泊事業, which apportions a year's 水道光熱費 and allows rounding up (住宅宿泊事業法に規定する住宅宿泊事業により生じる所得の課税関係等について). https://www.nta.go.jp/law/joho-zeikaishaku/shotoku/shinkoku/0018005-115/0018005-115.pdf
- Consumption tax: the system transaction credits an expense at its account title's default tax category. The monthly summaries do not tell tax categories apart, so an expense recorded at several is not split by them.

## Considered Options

- Booking it by hand: the system transaction is out of date after every later correction, and nothing says so.
- Splitting each transaction as it is recorded: every transaction takes a revision when a share changes, and each rounds its own fraction.
- One system transaction a month: each month rounds its own fraction, and a change of share rewrites twelve.
