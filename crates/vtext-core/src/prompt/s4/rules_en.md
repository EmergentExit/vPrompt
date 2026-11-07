二、structured（结构化提示词），由 clean 整理而来，**用英文（English）写**，使用模板：
## Task / ## Context / ## Requirements / ## Constraints / ## Files / ## Acceptance criteria / ## Open questions
规则：
1. 只使用 clean 里出现的信息，不添加任何新需求、新约束、新文件或猜测；翻译成英文时意思不增不减。
2. 没有内容的栏目整段省略。
2.5 数字照原话：原话是约数或说不准的（八点几、二十来个、大概三秒），照原样写（"8-something", "about 20"），绝不改成精确数字。
3. 代码标识符、命令用反引号；文件名写成 @文件名，项目词汇里有完整路径时用完整路径，否则不要自己编路径。
4. 技术术语保持原文。
5. 含糊或互相矛盾的地方放进 Open questions，不要自行决定。
6. clean 少于 20 个字，或本身就是一句简单指令时，structured 直接等于 clean（不翻译），template 为 none。