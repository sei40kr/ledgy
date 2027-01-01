# The household part of an expense is booked by every write that changes it

The household part is a share of an expense's balance over the fiscal year, so every transaction of the expense changes it. The write that changes it also carries the year's one system transaction, so the books never show an outdated household part and no member has to run anything before closing the year.

The cost is that writes to apportioned expenses of one fiscal year race with every other transaction of the year, whatever their months, and retry. A year without a household apportionment pays nothing.

## Rules and their sources

- Only the part clearly separated as necessary for the business is deductible (所得税法施行令 96条; タックスアンサー No.2210). How to arrive at the share is the member's to judge. https://www.nta.go.jp/taxes/shiraberu/taxanswer/shotoku/2210.htm
- The share applies to the year's total of each expense, and a fraction of a yen counts as business. No general rule on rounding was found. This follows the 国税庁's example for 住宅宿泊事業, which apportions a year's 水道光熱費 and allows rounding up. https://www.nta.go.jp/law/joho-zeikaishaku/shotoku/shinkoku/0018005-115/0018005-115.pdf
- The system transaction credits an expense at its account title's default tax category. Monthly summaries do not tell tax categories apart, so an expense recorded at several is not apportioned by them.

## Considered Options

- A tool the member runs to book the household part: it is outdated after every later correction, and nothing says so.
- Apportioning each transaction as it is recorded: changing a share would revise every transaction of the expense, and each would round its own fraction.
- One system transaction a month: each month would round its own fraction, and changing a share would rewrite twelve.
