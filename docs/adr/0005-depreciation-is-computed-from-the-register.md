# Depreciation is computed from the register, and a register write may not change a closed year

Each fixed asset's depreciation is computed from the register alone, never stored: `domain` walks the calendar years from the one the asset entered service in, so an asset older than the books needs no fiscal years before them. A fiscal year books it as its one system transaction whose source is depreciation.

Every register write carries the new content of that transaction for each open fiscal year it changes, in the same `TransactWriteItems` as the asset, so no failure leaves the register and the books apart. Several years may start or stop referencing the same own account title, and `TransactWriteItems` takes one action per item, so the write adds up their counts. A write that would need more than 100 actions is refused, which takes more than about 30 open fiscal years. A fiscal year created after its assets has no entry until it is booked by hand or a register write changes it.

Because the 減価償却費の計算 is recomputed, a closed year's figures would drift from its books if the register changed under it. A register write (registering, correcting, or soft-deleting an asset) is therefore refused if it would change any closed fiscal year's row for the asset, name included, and it carries a condition check of each open year whose row it changes, so a concurrent close cannot slip past. Every write, a booking by hand included, also puts the register's next version on a condition, so register writes never interleave and a booking computed from an older register never lands: the 少額減価償却資産 cap spans every asset entering service in a year, and a per-asset lock could not hold it.

The transaction credits each account title once, by the depreciation of all its assets, since a transaction takes at most 50 lines and a register may hold more assets than that.

## Rules and their sources

- Rates: 減価償却資産の耐用年数等に関する省令 別表第七 (acquired by 2007-03-31: 旧定額法, 旧定率法), 別表第八 (定額法), 別表第九 (acquired from 2007-04-01 to 2012-03-31: 250%定率法), and 別表第十 (acquired from 2012-04-01: 200%定率法), useful lives 2 to 100, kept in code as integer thousandths and hundred-thousandths. https://laws.e-gov.go.jp/law/340M50000040015
- 定率法: the opening book value × the 償却率, switching for good to the 改定取得価額 × the 改定償却率 from the first year the 調整前償却額 falls below the 償却保証額 (取得価額 × 保証率), compared before proration (所得税法施行令 120条の2; タックスアンサー No.2106). https://laws.e-gov.go.jp/law/340CO0000000096, https://www.nta.go.jp/taxes/shiraberu/taxanswer/shotoku/2106.htm
- 旧定額法 and 旧定率法: 旧定額法 depreciates the cost less a 残存価額 of 10%, 旧定率法 the opening book value, until the asset has lost 95% of its cost; from the next year, 2008 at the earliest, the rest goes in five equal parts, 均等償却 (所得税法施行令 120条, 134条; タックスアンサー No.2105). An intangible asset has no 残存価額 and depreciates to its whole cost. https://www.nta.go.jp/taxes/shiraberu/taxanswer/shotoku/2105.htm
- 定率法 is refused for a building acquired from 1998-04-01, for a 建物附属設備 or 構築物 acquired from 2016-04-01, and for an intangible asset (所得税法施行令 120条, 120条の2). The register therefore holds each asset's kind: an account title cannot tell, since a tenant may add its own.
- Conversion from private use: an asset that enters service half a year or more after it was acquired has lost value by 旧定額法 over 1.5 times its useful life for each year in between, at most 95% of a tangible asset's cost, and its base stays the cost (所得税法施行令 85条, 135条; タックスアンサー No.2109). https://www.nta.go.jp/taxes/shiraberu/taxanswer/shotoku/2109.htm
- Months: from the month the asset enters service, a partial month counting whole, over 12 (所得税法施行令 132条). The year of disposal runs to the month of disposal, as 所得税基本通達 49-54 allows. https://www.nta.go.jp/law/tsutatsu/kihon/shotoku/08/13.htm
- 備忘価額: a tangible asset stops at 1 yen, an intangible one at 0 (所得税法施行令 134条).
- 一括償却資産: 100,000 to under 200,000 yen, a third of the cost in each of three years from the year it enters service, with no proration, and still after it is disposed of (所得税法施行令 138条, 139条; 所得税基本通達 49-40の2). https://www.nta.go.jp/law/tsutatsu/kihon/shotoku/08/12.htm
- 少額減価償却資産の特例: acquired from 2006-04-01 to 2029-03-31, 100,000 to under 300,000 yen, or under 400,000 yen if acquired from 2026-04-01 (令和8年度改正), the whole cost in the year it enters service, at most 3,000,000 yen a calendar year (租税特別措置法 28条の2; タックスアンサー No.2100). The law prorates the cap by month in the year a business starts or ends; the books do not know that month, so Ledgy checks only the full cap, and that proration, like whether the member qualifies (青色申告, at most 400 employees), is the member's to judge. https://laws.e-gov.go.jp/law/332AC0000000026, https://www.nta.go.jp/taxes/shiraberu/taxanswer/shotoku/2100.htm
- Rounding: every yen fraction is rounded up, as the 確定申告書等作成コーナー does; the 決算書の書き方 states no rule. This covers the full-year amount, the 償却保証額, the proration, each third of an 一括償却資産 (the last takes what is left), and the 必要経費算入額 (depreciation × 事業専用割合). https://www.keisan.nta.go.jp/r7yokuaru/aoiroshinkoku/hitsuyokeihi/genkashokyakuhi/hasushori.html
- Columns: the 青色申告決算書 (一般用) 3ページ 減価償却費の計算, its ㋺ (取得価額, or the opening book value and then the 改定取得価額 under 定率法), ㋦, its 償却方法 (旧定額法, 旧定率法, 定額法, 定率法), and 摘要 (措法28の2, 改定償却, 均等償却). https://www.nta.go.jp/taxes/shiraberu/shinkoku/tebiki/2026/pdf/037.pdf

Ledgy books no 割増(特別)償却費 and does not take the elections of the 2012 transition: an asset acquired from 2007-04-01 to 2012-03-31 always uses the 250% rates, and one acquired from 2012-04-01 always the 200% rates. A disposal's own booking, such as a sale or the loss of the remaining book value, is a user transaction.

## Considered Options

- Writing the register first and each year's entry after it: a failure in between would leave an entry that no longer matches the register, and nothing would say so.
- Storing each year's depreciation: an asset older than the books would need its earlier years entered by hand, and a correction would have to rewrite every stored year.
- Walking the tenant's fiscal years instead of calendar years: an asset older than the books would have no years to walk.
- A revision history per asset, like transactions: the closed-year rule already keeps every filed report reproducible, and the register's own history is not a book the law requires.
- A standard 一括償却資産 account title: a tenant's own asset account title on the depreciation line serves, and a new standard name could collide with an own title a tenant already named so.
