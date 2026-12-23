# Ledgy

Double-entry bookkeeping for Japanese sole proprietors.

## Language

**Tenant**:
One set of books: the fiscal years, account titles, and transactions of a single business, shared by its **Members**. A Tenant may have a name, such as the business's trade name, that tells it apart from a Member's other Tenants.
_Avoid_: Office, workspace, organization, company

**Member**:
A user who may read and write a **Tenant**'s books. Every Member of a Tenant has the same rights, and one user may be a Member of several Tenants.
_Avoid_: Owner, admin, editor, collaborator

**Fiscal Year**:
The **Period** a **Tenant** closes its books over. A **Transaction** belongs to the Fiscal Year whose Period contains its date. Its opening balances are always derived from every earlier Fiscal Year, so correcting an earlier year changes them.
_Avoid_: Accounting period, term

**Period**:
The days a **Fiscal Year** covers (期間): whole calendar months, from the first day of one month to the last day of a month at most twelve months later. A Period never changes, and the Periods of a **Tenant**'s Fiscal Years never overlap.
_Avoid_: Term, span, date range

**Closing**:
Marking a **Fiscal Year** so its **Transactions** can no longer change. Any **Member** may reopen a closed Fiscal Year, and every closing and reopening is recorded.
_Avoid_: Locking, finalizing

**Transaction**:
One business event in a **Tenant**'s books, written as **Lines** whose debits and credits balance.
_Avoid_: Journal entry, voucher, draft

**Line**:
One row of a **Transaction**: a debit side, a credit side, or both, plus one memo. A side names an account title, a positive amount, and a tax category its account title allows.
_Avoid_: Posting, entry, split

**Account Title**:
A named category a **Line**'s side is booked to. It names the 青色申告決算書 line it is reported on and the tax categories its sides may carry, and every side carries one of them. An asset, revenue, or expense Account Title also names a default tax category for a side the client gives none. A tax category from the client that the Account Title does not allow is refused. A side names its Account Title by an ID that carries the Account Title's category: asset, liability, equity, revenue, or expense. Every **Tenant** shares the standard Account Titles, which never change, and adds its own, each named unlike any other it books to, which it can rename or delete only while no **Transaction** books to it.
_Avoid_: Account, ledger account, 科目コード

**Balance**:
An **Account Title**'s debits minus its credits up to a point in time, negative when its credits are larger. A side of a **Line** carries an amount, never a Balance.
_Avoid_: Amount, total, net

**Blue Return**:
The 青色申告決算書 (一般用) of a **Fiscal Year**: its 損益計算書 and its 貸借対照表, each line the sum of the **Balances** of the **Account Titles** reported on it, and its 減価償却費の計算, the **Depreciation** of each **Fixed Asset**. The 貸借対照表's 期首 column comes from the Fiscal Year's derived opening balances. Ledgy stops at 青色申告特別控除前の所得金額 and computes no deduction or tax.
_Avoid_: Tax return, financial statements, 確定申告書

**Monthly Trends**:
A **Fiscal Year** month by month (月次推移): each month of its **Period** with every **Account Title**'s debits, credits, and closing **Balance**, and the month's revenue, expenses, and profit. The first month opens with the Fiscal Year's derived opening balances, so a revenue's or expense's Balance runs on from the start of the Fiscal Year.
_Avoid_: Monthly report, monthly summary

**Partner**:
A business or person a **Tenant** trades with. A **Transaction** names any number of Partners, including none, and a Partner appears on any number of Transactions. Each Partner of a Tenant has its own name, and it can be renamed or deleted only while no Transaction names it.
_Avoid_: Customer, vendor, counterparty, client

**Tag**:
A label a **Member** defines to group **Transactions** across **Account Titles**. Each Tag of a **Tenant** has its own name, and it can be renamed or deleted only while no Transaction names it.
_Avoid_: Category, label, department

**Origin**:
What writes a **Transaction**: a **Member** recording it by hand, the **Household Apportionment** writing a **Household Transfer**, or booking **Depreciation** writing a **Depreciation Entry**. It never changes, and only a manual Transaction can be updated or deleted by a Member.
_Avoid_: Source, kind, type

**Household Apportionment**:
Splitting expenses a business pays partly for the household (家事按分): the household part of each expense **Account Title**'s **Balance** for a **Fiscal Year** moves to 事業主貸 by that year's **Household Transfer**, and recorded **Transactions** never change for it.
_Avoid_: Allocation, proration, split

**Business Share**:
The whole percent counted as business: of an expense **Account Title**'s **Balance** for a **Fiscal Year**, or of a **Fixed Asset**'s use (事業専用割合). An expense Account Title with none is wholly business. The household part is what remains after the business part is rounded down for a Balance and up for **Depreciation**.
_Avoid_: Ratio, rate, business percentage

**Household Transfer**:
The **Transaction** that books a **Fiscal Year**'s **Household Apportionment**, dated its last day. A Fiscal Year has at most one live Household Transfer.
_Avoid_: Adjustment entry, apportionment entry

**Fixed Asset**:
An asset the business uses over several years and expenses by **Depreciation** (固定資産), entered in its **Tenant**'s register with the asset **Account Title** it is booked on, its cost, the day it entered business use, its **Depreciation Method**, and its **Business Share**. Disposing of it records the day; it stays in the register.
_Avoid_: Equipment, property, item

**Depreciation Method**:
How a **Fixed Asset**'s cost becomes expense: 定額法 or 定率法 over its useful life, as an 一括償却資産 by thirds over three years, or under the 少額減価償却資産 rule at once in the year it enters business use.
_Avoid_: Schedule, plan

**Depreciation**:
The part of a **Fixed Asset**'s cost a **Fiscal Year** expenses (減価償却費), computed from the register alone by calendar year and the months of the year the asset was in business use.
_Avoid_: Amortization, write-down

**Depreciation Entry**:
The **Transaction** that books a **Fiscal Year**'s **Depreciation**, dated its last day. A Fiscal Year has at most one live Depreciation Entry.
_Avoid_: Depreciation journal, adjustment entry

**Revision**:
The full content of a **Transaction** at one point in its history. A Revision never changes once recorded, and editing or deleting a Transaction adds a new one.
_Avoid_: Version, history entry, audit log

**Supporting Document**:
One file, such as a receipt or an invoice, that evidences any number of **Transactions**. A **Member** uploads the file and then registers it, and its content never changes once stored. It can be deleted only while no Transaction references it, and its file stays readable afterwards.
_Avoid_: Attachment, receipt, evidence, voucher
