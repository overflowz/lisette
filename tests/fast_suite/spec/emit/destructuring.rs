use crate::assert_emit_snapshot;

#[test]
fn destructuring_assignment_lowers_through_rhs_temp() {
    assert_emit_snapshot!(
        r#"
struct Rect { width: int, height: int }

fn pair() -> (int, int) {
  (1, 2)
}

fn main() {
  let mut a = 1
  let mut b = 2
  (a, b) = (b, a)
  let mut c = 0
  let mut d = 0
  (c, d) = pair()
  let mut width = 0
  let mut height = 0
  let r = Rect { width: 3, height: 4 }
  Rect { width, height } = r
  let mut x = 0
  let mut y = 0
  [x, y] = [5, 6]
  let _ = a + b + c + d + width + height + x + y
}
"#
    );
}

#[test]
fn destructuring_assignment_captures_target_places_before_writes() {
    assert_emit_snapshot!(
        r#"
struct Box { v: int }
struct Holder { r: mut Ref<Box> }

struct Counter { n: int }

fn checked_idx(counter: mut Ref<Counter>, expected: int, value: int) -> int {
  if counter.n != expected {
    panic("target operands were not evaluated left to right")
  }
  counter.n += 1
  value
}

fn checked_rhs(counter: mut Ref<Counter>, expected: int, value: int) -> int {
  if counter.n != expected {
    panic("right-hand side was not evaluated after target operands")
  }
  counter.n += 1
  value
}

fn main() {
  let mut i = 0
  let mut arr = [5, 6, 7]
  (i, arr[i]) = (1, 0)
  if i != 1 || arr[0] != 0 {
    panic("aliased target index used the written value")
  }

  let mut index = 0
  let mut other = [10, 20, 30]
  let mut a = 0
  let mut position = 0
  (position, (other[index], position), a) = (1, (99, 2), 3)
  if position != 2 || other[0] != 99 || a != 3 {
    panic("nested target places were not captured before writes")
  }

  let mut b1 = Box { v: 1 }
  let mut b2 = Box { v: 2 }
  let mut h = Holder { r: &b1 }
  (h.r, h.r.v) = (&b2, 10)
  if b1.v != 10 || b2.v != 2 || h.r.v != 2 {
    panic("reference field receiver was not captured")
  }

  let replacement = Box { v: 9 }
  let mut p = &b1
  (p, p.*) = (&b2, replacement)
  if b1.v != 9 || b2.v != 2 || p.v != 2 {
    panic("reference target was not captured")
  }

  let mut counter = Counter { n: 0 }
  let mut middle = 0
  let mut target_arr = [0, 0, 0]
  (
    target_arr[checked_idx(&counter, 0, 0)],
    middle,
    target_arr[checked_idx(&counter, 1, 2)],
  ) = (
    checked_rhs(&counter, 2, 5),
    checked_rhs(&counter, 3, 6),
    checked_rhs(&counter, 4, 7),
  )
  if middle != 6 || target_arr[0] != 5 || target_arr[2] != 7 {
    panic("destructuring write results changed")
  }

  let mut discarded = Counter { n: 0 }
  (_, _) = (
    checked_rhs(&discarded, 0, 1),
    checked_rhs(&discarded, 1, 2),
  )
  if discarded.n != 2 {
    panic("all-wildcard destructuring did not evaluate the right-hand side once")
  }
}
"#
    );
}

#[test]
fn bare_record_parameters_destructure_named_structs() {
    assert_emit_snapshot!(
        r#"
struct Rect { width: int, height: int }

fn area({ width, height }: Rect) -> int {
  width * height
}

fn main() {
  let r = Rect { width: 3, height: 4 }
  let _ = area(r)
}
"#
    );
}
