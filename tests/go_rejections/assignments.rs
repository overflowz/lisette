//! Assignment targets, places, and write positions against `go/types`, including
//! Go functions whose Lisette bindings lift `any` parameters into synthetic type params.

use crate::{Case, Family, Intended};

pub const FAMILY: Family = Family {
    name: "assignments",
    // Lisette policy, not Go rule: `let` bindings are immutable by default, a read-only
    // `Ref<T>` does not permit writes, and absence is `Option` rather than `nil`.
    // `BothReject` is checked before these, so they never excuse rejecting what Go rejects.
    intended: &[
        Intended {
            code: "infer.immutable",
            except: &[],
        },
        Intended {
            code: "infer.write_through_read_only",
            except: &[],
        },
        Intended {
            code: "resolve.nil_not_supported",
            except: &[],
        },
    ],
};

const DECLARATIONS_LIS: &str = r#"
struct P { pub x: int, pub f: fn() -> int }
impl P {
  fn m(self) -> int { self.x }
}
fn make_p() -> P { P { x: 1, f: || 2 } }
"#;

struct Builder {
    cases: Vec<Case>,
}

impl Builder {
    fn add(&mut self, label: &str, lisette_stmt: &str, go_stmt: &str) {
        let id = format!("{label}/{}", slug(lisette_stmt));
        let main_lis = format!(
            "import \"go:fmt\"\nimport \"go:io\"\nimport \"go:math\"\nimport \"go:strconv\"\nimport \"go:encoding/json\"\nimport \"go:net/http\"\nimport \"go:strings\"\n\n{DECLARATIONS_LIS}\nfn main() {{\n  let mut v = 1\n  let ro = 1\n  let mut s = P {{ x: 1, f: || 2 }}\n  let ro_s = P {{ x: 1, f: || 2 }}\n  let mut xs = [1, 2, 3]\n  let ro_xs = [1, 2, 3]\n  let mut arr = Array.new<int, 3>()\n  arr[0] = 1\n  let mut t = (1, 2)\n  let mut mp = Map.new<string, int>()\n  mp[\"k\"] = 1\n  let mut ps = Map.new<string, P>()\n  ps[\"k\"] = P {{ x: 1, f: || 2 }}\n  let mut mr = &s\n  let rr = &ro_s\n  {lisette_stmt}\n  fmt.Println(v, ro, s.x, ro_s.x, xs[0], ro_xs[0], arr[0], t.0, mr.*.x, rr.*.x)\n}}\n"
        );
        let main_go = format!(
            "package main\n\nimport (\n\t\"encoding/json\"\n\t\"fmt\"\n\t\"io\"\n\t\"math\"\n\t\"net/http\"\n\t\"strconv\"\n\t\"strings\"\n)\n\ntype P struct {{\n\tX int\n\tF func() int\n}}\nfunc (p P) M() int {{ return p.X }}\nfunc makeP() P {{ return P{{X: 1, F: func() int {{ return 2 }}}} }}\n\ntype E int\nconst EA E = 0\n\nvar _ = json.Marshal\nvar _ = http.DefaultClient\nvar _ = strings.NewReader\nvar _ = math.MaxInt\nvar _ = io.EOF\nvar _ = strconv.Atoi\n\nfunc main() {{\n\tv := 1\n\tro := 1\n\ts := P{{X: 1, F: func() int {{ return 2 }}}}\n\troS := P{{X: 1, F: func() int {{ return 2 }}}}\n\txs := []int{{1, 2, 3}}\n\troXs := []int{{1, 2, 3}}\n\tarr := [3]int{{1, 0, 0}}\n\tmp := map[string]int{{\"k\": 1}}\n\tps := map[string]P{{\"k\": {{X: 1}}}}\n\tmr := &s\n\trr := &roS\n\t_ = v\n\t_ = ro\n\t_ = s\n\t_ = roS\n\t_ = xs\n\t_ = roXs\n\t_ = arr\n\t_ = mp\n\t_ = ps\n\t_ = mr\n\t_ = rr\n\t{go_stmt}\n\tfmt.Println(\"done\")\n}}\n"
        );
        self.cases.push(Case {
            id,
            files: vec![("main.lis".to_string(), main_lis)],
            reference: Some(vec![("main.go".to_string(), main_go)]),
        });
    }
}

fn slug(stmt: &str) -> String {
    stmt.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '"' => '\'',
            '/' => '-',
            other => other,
        })
        .collect()
}

pub fn cases() -> Vec<Case> {
    let mut b = Builder { cases: Vec::new() };

    let int_targets: &[(&str, &str, &str)] = &[
        ("local_mut", "v", "v"),
        ("local_ro", "ro", "ro"),
        ("field_mut", "s.x", "s.X"),
        ("field_ro", "ro_s.x", "roS.X"),
        ("ref_field_mut", "mr.*.x", "mr.X"),
        ("ref_field_ro", "rr.*.x", "rr.X"),
        ("slice_index_mut", "xs[0]", "xs[0]"),
        ("slice_index_ro", "ro_xs[0]", "roXs[0]"),
        ("array_index_mut", "arr[0]", "arr[0]"),
        ("map_index", "mp[\"k\"]", "mp[\"k\"]"),
        ("call_field", "make_p().x", "makeP().X"),
        ("struct_lit_field", "P { x: 1, f: || 2 }.x", "P{X: 1}.X"),
        ("map_struct_field", "ps[\"k\"].x", "ps[\"k\"].X"),
    ];
    for (label, lhs_l, lhs_g) in int_targets {
        for op in ["=", "+=", "-=", "*="] {
            b.add(
                &format!("int{op}/{label}"),
                &format!("{lhs_l} {op} 2"),
                &format!("{lhs_g} {op} 2"),
            );
        }
    }

    // Function-typed places: RHS types always match, isolating place-ness from types.
    let fn_targets: &[(&str, &str)] = &[
        ("method_local", "s.m"),
        ("method_ro", "ro_s.m"),
        ("method_ref", "mr.m"),
        ("method_ro_ref", "rr.m"),
        ("field_fn", "s.f"),
        ("field_fn_ro", "ro_s.f"),
        ("pkg_fn", "strconv.Atoi"),
    ];
    let fn_rhs: &[(&str, &str, &str)] = &[
        ("lit", "|| 3", "func() int { return 3 }"),
        ("same_value", "SELF", "func() int { return 5 }"),
        ("other_fn", "s.f", "s.F"),
    ];
    for (label, lhs_l) in fn_targets {
        for (rlabel, rhs_l_tmpl, go_rhs) in fn_rhs {
            if *label == "pkg_fn" {
                continue;
            }
            let rhs_l = rhs_l_tmpl.replace("SELF", lhs_l);
            let lhs_g = lhs_l_go(label);
            b.add(
                &format!("fn_assign/{label}/{rlabel}"),
                &format!("{lhs_l} = {rhs_l}"),
                &format!("{lhs_g} = {go_rhs}"),
            );
        }
    }

    let extras: &[(&str, &str, &str)] = &[
        (
            "pkg_fn_exact",
            "strconv.Atoi = strconv.Atoi",
            "strconv.Atoi = strconv.Atoi",
        ),
        (
            "pkg_fn_other",
            "strconv.Atoi = strconv.Itoa",
            "strconv.Atoi = strconv.Itoa",
        ),
        ("pkg_var_self", "io.EOF = io.EOF", "io.EOF = io.EOF"),
        ("pkg_var_nil", "io.EOF = nil", "io.EOF = nil"),
        (
            "pkg_const",
            "math.MaxInt = math.MaxInt",
            "math.MaxInt = math.MaxInt",
        ),
        ("enum_variant", "E.A = E.A", "EA = EA"),
        (
            "const_local",
            "const K = 1\n  K = 2",
            "const K = 1\n\tK = 2",
        ),
        ("subslice", "xs[1..2] = [7]", "xs[1:2] = []int{7}"),
        ("tuple_elem", "t.0 = 5", "tv := 1\n\t_ = tv\n\ttv = 5"),
        ("deref_ro_target", "rr.* = P { x: 2, f: || 3 }", "roS.X = 2"),
        (
            "json_value_let",
            "let f = json.Unmarshal\n  let mut v = 1\n  let _ = f(\"1\".bytes(), &v)",
            "f := json.Unmarshal\n\t_ = f",
        ),
        (
            "json_method_value_let",
            "let mut r = strings.NewReader(\"[1]\")\n  let mut d = json.NewDecoder(r)\n  let f = d.Decode\n  let mut v = [0]\n  let _ = f(&v)",
            "r := strings.NewReader(\"[1]\")\n\td := json.NewDecoder(r)\n\tf := d.Decode\n\t_ = f",
        ),
        (
            "json_named_fn_type_arg",
            "let mut h: http.HandlerFunc = |_, _| {}\n  let _ = json.Unmarshal(\"null\".bytes(), &h)",
            "var h http.HandlerFunc\n\t_ = json.Unmarshal([]byte(\"null\"), &h)\n\t_ = h",
        ),
        ("json_bare_stmt", "json.Unmarshal", "_ = json.Unmarshal"),
        (
            "destructure_two",
            "let mut a = 1\n  let mut b = 2\n  (a, b) = (b, a)",
            "a, b := 1, 2\n\ta, b = b, a\n\t_, _ = a, b",
        ),
        (
            "destructure_method_leaf",
            "let mut a = 1\n  (s.m, a) = (|| 2, 3)",
            "s.M = func() int { return 2 }",
        ),
    ];
    for (label, lis, go) in extras {
        b.add(label, lis, go);
    }

    b.cases
}

fn lhs_l_go(label: &str) -> &'static str {
    match label {
        "method_local" | "method_ref" => "s.M",
        "method_ro" | "method_ro_ref" => "roS.M",
        "field_fn" => "s.F",
        "field_fn_ro" => "roS.F",
        _ => unreachable!("unknown fn target label"),
    }
}
