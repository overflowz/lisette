use crate::_harness::infer::checker_errors;
use crate::_harness::infer::has_code;
use crate::spec::infer::*;

#[test]
fn bare_record_patterns_bind_named_struct_fields() {
    infer(
        r#"
struct Rect { width: int, height: int }

fn area({ width, height }: Rect) -> int {
  width * height
}

fn classify(r: Rect) -> int {
  match r {
    { width: 0, height: 0 } => 0,
    { width, height } => width + height,
  }
}

fn main() {
  let r = Rect { width: 2, height: 3 }
  let { width, height } = r
  let _ = area(r) + classify(r) + width + height
}
"#,
    )
    .assert_no_errors();
}

#[test]
fn destructuring_parameters_cover_functions_methods_and_lambdas() {
    infer(
        r#"
struct Rect { width: int, height: int }
struct Pair { a: int, b: int }

impl Pair {
  fn sum((x, y): (int, int)) -> int {
    x + y
  }

  fn combined({ a, b }: Pair) -> int {
    a * 10 + b
  }
}

fn main() {
  let r = Rect { width: 2, height: 3 }
  let p = Pair { a: 4, b: 5 }
  let f = |{ width, height }: Rect| width - height
  let _ = f(r) + Pair.sum((1, 2)) + Pair.combined(p)
}
"#,
    )
    .assert_no_errors();
}

#[test]
fn destructuring_assignments_support_nested_shapes_and_wildcards() {
    infer(
        r#"
struct Rect { width: int, height: int }

fn pair() -> (int, int) {
  (1, 2)
}

fn main() {
  let mut a = 0
  let mut b = 0
  let mut c = 0
  let mut width = 0
  let mut height = 0
  (a, b) = pair()
  (a, (b, c)) = (1, (2, 3))
  [width, height] = [4, 5]
  Rect { width, height } = Rect { width: 6, height: 7 }
  let r = Rect { width: 8, height: 9 }
  Rect { width, .. } = r
  (_, height) = (0, 10)
  let _ = a + b + c + width + height
}
"#,
    )
    .assert_no_errors();
}

#[test]
fn destructuring_assignment_requires_mutable_places() {
    let errors = checker_errors(
        r#"
fn main() {
  let a = 1
  let mut b = 2
  (a, b) = (b, a)
  let _ = (a, b)
}
"#,
        &[],
    );
    assert!(
        has_code(&errors, "infer.immutable"),
        "expected immutable target diagnostic, got: {errors:?}"
    );
}

#[test]
fn destructuring_assignment_reports_missing_struct_fields() {
    let errors = checker_errors(
        r#"
struct Rect { width: int, height: int }

fn main() {
  let r = Rect { width: 2, height: 3 }
  let mut width = 0
  Rect { width } = r
  let _ = width
}
"#,
        &[],
    );
    assert!(
        has_code(&errors, "infer.pattern_missing_fields"),
        "expected missing field diagnostic, got: {errors:?}"
    );
}
