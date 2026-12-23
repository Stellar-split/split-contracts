# Conditional payments, revenue shares, royalties, and profit sharing

Conditional payments use the existing `PaymentCondition` rules and emit either
`cond_pay` or `cond_skip`; the regression test covers both outcomes.

Revenue-share plans use immutable basis-point allocations that must sum to
10,000. Each distribution transfers the payer's amount to the contract and
immediately splits it; rounding dust goes to the last recipient. A receipt is
stored for every distribution, and the plan exposes cumulative amount and
count.

Royalty schedules use a fixed basis-point rate and owner. `pay_royalty`
transfers the calculated amount from the payer to the owner and stores a sale
and royalty receipt. Schedule getters report cumulative sales, royalties, and
payment count.

Profit sharing is provided by the existing cooperative API: members set
shares at creation, profits are deposited and credited pro rata, and members
claim their accumulated balances.
