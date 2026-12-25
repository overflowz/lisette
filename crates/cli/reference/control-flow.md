---
title: "Control flow"
description: "Blocks, if else, for, while, loop, break, continue, return, defer"
---

## Blocks

A block is a sequence of expressions inside braces. The last expression is the block's value. Bindings inside a block are not visible outside of it.

```lisette
let value = {
  let a = 1
  let b = 2
  // !callout-right `value` is `3`
  a + b
}
```

## `if else`

`if` runs a block when a condition is `true`.

```lisette
if attempts >= 3 {
  locked = true
}
```

An optional `else` runs a block when the condition is `false`.

```lisette
if balance >= price {
  balance -= price
} else {
  declined += 1
}
```

An `if` with an `else` produces the value of the branch that runs. Every branch must produce the same type.

```lisette
// !callout-center[/result/] `string`
// !callout-center[/"pass"/] `string`
// !callout-center[/"fail"/] `string`
let result = if get_score() >= 80 { "pass" } else { "fail" }
```

## `if let`

Runs the body when a [pattern](/docs/pattern-matching/) matches. Typically used with `Option`.

```lisette
let mut ages = Map.new<string, int>()
ages["Alice"] = 30

if let Some(age) = ages.get("Alice") {
  fmt.Println(f"Alice is {age}")
}
```

With an `else`, `if let` returns the value of the branch that runs:

```lisette
let message = if let Some(age) = ages.get("Bob") {
  f"Bob is {age}"
} else {
  "Bob's age is unknown"
}
```

### Let chains

Combine pattern tests and boolean conditions with `&&`. Bindings introduced by a `let` are available to later conditions and the `if` body, and evaluation short-circuits from left to right:

```lisette
if let Some(user) = users.get(id)
  && user.active
  && let Some(team) = teams.get(user.team_id)
{
  fmt.Println(user.name, team.name)
}
```

A chain may start with a boolean expression, such as `if ready && let Some(user) = users.get(id)`. At least one let operand makes it a let chain. `||` cannot combine let-chain operands and `let` conditions cannot be wrapped in parentheses. Parenthesize boolean expressions that use `&&` or `||` inside a `let` scrutinee or chain operand:

```lisette
if let valid = (a && b) && let Some(value) = values.get(i) {
  // ...
}
```

The same syntax works with `while let`:

```lisette
while let Some(user) = users.get(i)
  && user.active
  && let Some(team) = teams.get(user.team_id)
{
  handle(user, team)
  i += 1
}
```

Bindings introduced by the chain are not available in the `else` branch.

## `for`

Iterates over a collection or range.

```lisette
// !callout-above[/item/] read-only copy of each element
for item in items {
  fmt.Println(item)
}
// !callout-above[/item/] mutable copy of each element
for mut item in items {
  item *= 2
  fmt.Println(item)
}
```

Writing to a mutable copy does not affect the original. To write to the original in the collection, write through the index.

```lisette
for mut item in items {
  // !callout-right does not change `items`
  item *= 2
  fmt.Println(item)
}

for i in 0..items.length() {
  // !callout-right changes `items`
  items[i] *= 2
}
```

`for mut` makes a `Slice`, `Map`, or `Ref` element writable, so a write through it changes the original.

```lisette
let mut rows = [[1, 2], [3, 4]]
// !callout-above[/row/] `mut Slice<int>`
for mut row in rows {
  // !callout-right changes `rows`
  row[0] = 99
}
```

Supported iterables:

| Iterable                                        | Element type |
| ----------------------------------------------- | ------------ |
| `Slice<T>`                                      | `T`          |
| `Array<T, N>`                                   | `T`          |
| `Map<K, V>`                                     | `(K, V)`     |
| `Range<T>`, `RangeInclusive<T>`, `RangeFrom<T>` | `T`          |
| `Channel<T>`, `Receiver<T>`                     | `T`          |
| `EnumeratedSlice<T>`                            | `(int, T)`   |
| `iter.Seq<T>`                                   | `T`          |
| `iter.Seq2<K, V>`                               | `(K, V)`     |

A loop over a `Map` must bind each entry as a `(key, value)` pair:

```lisette
for (name, age) in ages {
  fmt.Println(name, age)
}
```

[`enumerate()`](/docs/prelude/slice/#sliceenumerate) pairs each element of a `Slice` with its index:

```lisette
for (i, item) in items.enumerate() {
  fmt.Println(i, item)
}
```

## `while`

Repeats while a condition is `true`.

```lisette
let mut total = 0
while total < 10 {
  total += 3
}
```

## `while let`

Repeats as many times as a pattern matches.

```lisette
let mut i = 0
while let Some(item) = items.get(i) {
  fmt.Println(item)
  i += 1
}
```

`while let` also supports let chains with `&&` conditions and multiple `let` bindings, evaluated left to right:

```lisette
while let Some(item) = items.get(i) && item.active {
  fmt.Println(item)
  i += 1
}
```

## `loop`

Loops forever. Exit with `break`.

```lisette
let mut n = 0
loop {
  n += 1
  if n == 10 {
    break
  }
}
```

`break` can carry a value, which becomes the value of the `loop`.

```lisette
let mut n = 0
let result = loop {
  n += 7
  if n > 20 {
    // !callout-right `result` is `21`
    break n
  }
}
```

A bare `break` gives the loop type `()`.

## `break` and `continue`

`break` exits a loop. `continue` skips to the next iteration of the loop.

```lisette
for i in 0..100 {
  if i % 2 == 0 {
    continue
  }
  if i > 50 {
    break
  }
  fmt.Println(i)
}
```

### Labeled loops

Prefix a loop with `label:` to target it from nested loops. Use `break label` or `continue label`; unlabeled jumps still apply to the innermost loop.

```lisette
search: for row in rows {
  for cell in row {
    if cell < 0 {
      continue search
    }
    if cell == target {
      break search
    }
  }
}
```

Labels work on `for`, `while`, `while let`, and `loop`. A labeled `break` can carry a value when it targets a `loop` expression:

```lisette
let pair = find: loop {
  for i in 0..10 {
    if found(i) {
      break find (i, value(i))
    }
  }
}
```

A label is visible only inside its loop body. Nested loops cannot reuse an active label; sequential loops may reuse the same name.

## `return`

Returns early from the current function. A bare `return` returns `()`.

```lisette
fn find(items: Slice<int>, target: int) -> Option<int> {
  for i in 0..items.length() {
    if items[i] == target {
      // !callout-right early return
      return Some(i)
    }
  }
  None
}
```

## `defer`

Schedules an expression to run whenever the enclosing function returns.

```lisette
fn file_size(path: string) -> Result<int64, error> {
  let file = os.Open(path)?
  // !callout-right runs whether `file.Stat()` succeeds or fails
  defer file.Close()
  let info = file.Stat()?
  Ok(info.Size())
}
```

When a function has several `defer` calls, the last one scheduled runs first.

```lisette
defer fmt.Println("first")
// !callout-right runs before `first`
defer fmt.Println("second")
```

A `defer` block groups cleanup steps that belong together. Inside one block the steps run in the order written, top to bottom.

```lisette
defer {
  // !callout-right runs first
  conn.flush()
  // !callout-right runs second
  conn.close()
}
```

