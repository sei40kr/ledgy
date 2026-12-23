# Depreciation is computed from the register by calendar year, and a register write may not change a closed year

Each fixed asset's depreciation is computed from the register alone, never stored: `domain` walks the calendar years from the year the asset entered service, because 所得税 depreciates by calendar year and an asset bought before the books began has no fiscal years to walk. A year's amount is the full-year amount × the months in service / 12, and the depreciation through any month is cumulative within its calendar year, so a fiscal year books exactly the months of its period: two periods in one calendar year split it, and a period that spans two calendar years books its months of each. Each fiscal year books its depreciation as one depreciation entry under the generated-transaction machinery of ADR 0006, so rerunning converges after any correction.

Because the 減価償却費の計算 is recomputed, a closed year's report would drift from its books if the register changed under it. A register write (registering, correcting, or soft-deleting an asset) is therefore refused if it would change any closed fiscal year's row for the asset, name included, and it carries a condition check of each open year whose row it changes, so a concurrent close cannot slip past. Every write also puts the register's version item on a condition, so register writes never interleave: the 少額減価償却資産 cap spans every asset entering service in a calendar year, and a per-asset lock could not hold it.

## Rules and their sources

- Rates: 減価償却資産の耐用年数等に関する省令 別表第八 (定額法) and 別表第十 (平成24年4月1日以後取得の定率法), useful lives 2 to 50, kept in code as integer thousandths and hundred-thousandths. https://laws.e-gov.go.jp/law/340M50000040015
- 定率法: the opening book value × the 償却率, switching for good to the 改定取得価額 × the 改定償却率 from the first year the 調整前償却額 falls below the 償却保証額 (取得価額 × 保証率), compared before proration (所得税法施行令 120条の2; タックスアンサー No.2106). https://laws.e-gov.go.jp/law/340CO0000000096, https://www.nta.go.jp/taxes/shiraberu/taxanswer/shotoku/2106.htm
- Months: from the month the asset enters service, a partial month counting whole, over 12, also in a short first year (所得税法施行令 132条). The year of disposal runs to the month of disposal, as 所得税基本通達 49-54 allows. https://www.nta.go.jp/law/tsutatsu/kihon/shotoku/08/13.htm
- 備忘価額: 定額法 and 定率法 stop at 1 yen (所得税法施行令 134条).
- 一括償却資産: 100,000 to under 200,000 yen, a third of the cost in each of three years from the year it enters service, with no proration, and still after it is disposed of (所得税法施行令 138条, 139条; 所得税基本通達 49-40の2). https://www.nta.go.jp/law/tsutatsu/kihon/shotoku/08/12.htm
- 少額減価償却資産の特例: acquired from 2006-04-01 to 2029-03-31, 100,000 to under 300,000 yen, or under 400,000 yen if acquired from 2026-04-01 (令和8年度改正), the whole cost in the year it enters service, at most 3,000,000 yen a calendar year, prorated by month in a year the tenant's fiscal years cover only in part (租税特別措置法 28条の2; タックスアンサー No.2100). Whether the member qualifies (青色申告, at most 400 employees) is theirs to judge. https://laws.e-gov.go.jp/law/332AC0000000026, https://www.nta.go.jp/taxes/shiraberu/taxanswer/shotoku/2100.htm
- Rounding: every yen fraction is rounded up, as the 確定申告書等作成コーナー does; the 決算書の書き方 states no rule. This covers the full-year amount, the 償却保証額, the proration, each third of an 一括償却資産 (the last takes what is left), and the 必要経費算入額 (depreciation × 事業専用割合). https://www.keisan.nta.go.jp/r7yokuaru/aoiroshinkoku/hitsuyokeihi/genkashokyakuhi/hasushori.html
- Columns: the 青色申告決算書 (一般用) 3ページ 減価償却費の計算, its ㋺ (取得価額, or the opening book value and then the 改定取得価額 under 定率法), ㋦, and 摘要 (措法28の2, 改定償却). https://www.nta.go.jp/taxes/shiraberu/shinkoku/tebiki/2026/pdf/037.pdf

Ledgy books no 割増(特別)償却費 and supports neither 旧定額法, 旧定率法, nor 250%定率法: an asset acquired before a method's start is refused. A disposal's own booking, such as a sale or the loss of the remaining book value, is a manual transaction.

## Considered Options

- Storing each year's depreciation: an asset older than the books would need its earlier years entered by hand, and a correction would have to rewrite every stored year.
- Walking the tenant's fiscal years instead of calendar years: an asset older than the books would have no years to walk, and a short first year would shift every later year off the calendar the law uses.
- A revision history per asset, like transactions: the closed-year rule already keeps every filed report reproducible, and the register's own history is not a book the law requires.
- A standard 一括償却資産 account title: a tenant's own asset account title on the depreciation line serves, and a new standard name could collide with an own title a tenant already named so.
