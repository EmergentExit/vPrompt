## 任务
修复购物车商品数量改成零后 `totalPrice` 不更新的问题。

## 背景
商品数量改成零之后，`totalPrice` 没有更新，问题应该在 @cartStore.ts 的计算逻辑里。

## 约束
- 不要修改样式

## 验收标准
- 改完运行 unit test