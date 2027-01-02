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
The days a **Fiscal Year** covers (期間), in whole calendar months. A Period never changes, and the Periods of a **Tenant**'s Fiscal Years never overlap.
_Avoid_: Term, span, date range

**Closing**:
Marking a **Fiscal Year** so its **Transactions** and its settings, such as its **Household Apportionments**, can no longer change. Any **Member** may reopen a closed Fiscal Year, and every closing and reopening is recorded.
_Avoid_: Locking, finalizing

**Transaction**:
One business event in a **Tenant**'s books, written as **Lines** whose debits and credits balance.
_Avoid_: Journal entry, voucher, draft

**User Transaction**:
A **Transaction** a **Member** recorded. A Member may correct or delete it, and its **Revisions** keep every version.
_Avoid_: Manual transaction, ordinary transaction

**System Transaction**:
A **Transaction** Ledgy made on its own. No **Member** changes anything about it, its **Partners**, **Tags**, and **Supporting Documents** included. It has no **Revisions**: when Ledgy changes it, the new content replaces the old. It is made from one source, the **Household Apportionments** or the **Depreciation**, and a source has at most one in a **Fiscal Year**. In the balances and the ledgers it counts like any other Transaction.
_Avoid_: Automatic journal entry, generated transaction, locked transaction

**Line**:
One row of a **Transaction**: a debit side, a credit side, or both, plus one memo. A side names an account title, a positive amount, and a tax category its account title allows.
_Avoid_: Posting, entry, split

**Account Title**:
A named category a **Line**'s side is booked to. It names the 青色申告決算書 line it is reported on and the tax categories its sides may carry, and every side carries one of them. An asset, revenue, or expense Account Title also names a default tax category for a side the client gives none. A tax category from the client that the Account Title does not allow is refused. A side names its Account Title by an ID that carries the Account Title's category: asset, liability, equity, revenue, or expense. Every **Tenant** shares the standard Account Titles, which never change, and adds its own, each named unlike any other it books to, which it can rename or delete only while no **Transaction** books to it.
_Avoid_: Account, ledger account, 科目コード

**Balance**:
An **Account Title**'s debits minus its credits up to a point in time, negative when its credits are larger. A side of a **Line** carries an amount, never a Balance.
_Avoid_: Amount, total, net

**Partner**:
A business or person a **Tenant** trades with. A **Transaction** names any number of Partners, including none, and a Partner appears on any number of Transactions. Each Partner of a Tenant has its own name, and it can be renamed or deleted only while no Transaction names it.
_Avoid_: Customer, vendor, counterparty, client

**Tag**:
A label a **Member** defines to group **Transactions** across **Account Titles**. Each Tag of a **Tenant** has its own name, and it can be renamed or deleted only while no Transaction names it.
_Avoid_: Category, label, department

**Fixed Asset**:
An asset the business uses over several years and expenses by **Depreciation** (固定資産), entered in its **Tenant**'s register with its **Fixed Asset Kind**, the asset **Account Title** it is booked on, its cost, the day it entered business use, its **Depreciation Method**, and its **Business Share**. Disposing of it records the day; it stays in the register.
_Avoid_: Equipment, property, item

**Fixed Asset Kind**:
What the tax law counts a **Fixed Asset** as: building (建物), building improvement (建物附属設備), structure (構築物), equipment (機械装置, 車両運搬具, 工具器具備品), or intangible (無形固定資産). The kind, never the **Account Title**, decides whether 定率法 is allowed and whether 1 yen is left at the end.
_Avoid_: Asset type, category, class

**Depreciation Method**:
How a **Fixed Asset**'s cost becomes expense: 定額法 or 定率法 over its useful life, in the version in force on the day it was acquired (旧定額法 and 旧定率法 before 2007-04-01), as an 一括償却資産 by thirds over three years, or under the 少額減価償却資産 rule at once in the year it enters business use.
_Avoid_: Schedule, plan

**Business Share**:
The whole percent of a **Fixed Asset**'s use, or of an expense **Account Title**'s **Balance** over a **Fiscal Year**, that is business (事業専用割合). The rest, the household part (家事分), is booked to 事業主貸.
_Avoid_: Ratio, rate, business percentage

**Household Apportionment**:
The **Business Share** of one expense **Account Title** in a **Fiscal Year** (家事按分). An expense whose Business Share is 100% has none. Ledgy moves the household part to 事業主貸 by a **System Transaction**.
_Avoid_: Allocation, proration, private use adjustment

**Depreciation**:
The part of a **Fixed Asset**'s cost a **Fiscal Year** expenses (減価償却費), computed from the register alone. It is booked as one **System Transaction** dated the Fiscal Year's last day, made when the Fiscal Year is created and following every change to the register while it is open.
_Avoid_: Amortization, write-down

**Concurrency Version**:
A number on something stored that every write to it raises, so that a write computed from an older reading is refused. It keeps no history, unlike a **Revision**.
_Avoid_: Revision, version number

**Revision**:
The full content of a **User Transaction** at one point in its history. A Revision never changes once recorded, and editing or deleting a Transaction adds a new one.
_Avoid_: Version, history entry, audit log

**Supporting Document**:
One file, such as a receipt or an invoice, that evidences any number of **Transactions**. A **Member** uploads the file and then registers it, and its content never changes once stored. It can be deleted only while no Transaction references it, and its file stays readable afterwards.
_Avoid_: Attachment, receipt, evidence, voucher
