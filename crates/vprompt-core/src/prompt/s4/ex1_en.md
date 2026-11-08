## Task
Fix `totalPrice` not updating after an item quantity is set to zero in the cart.

## Context
After changing an item's quantity to zero, `totalPrice` does not update; the bug is probably in the calculation in @cartStore.ts.

## Constraints
- Do not change the styles

## Acceptance criteria
- Run the unit tests after the change