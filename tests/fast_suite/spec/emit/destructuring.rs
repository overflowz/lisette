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
