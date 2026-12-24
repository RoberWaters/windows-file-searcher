//! The search box calculator: "12*3,5", "(2+3)^2", "15% * 80".

/// Maximum nesting. Prevents exhausting the stack with thousands of parentheses.
const DEPTH: u32 = 64;

/// Result of an operation, or `None` if the text is not one. A lone number does
/// not count: whoever types it is looking for a file.
pub fn evaluate(text: &str) -> Option<f64> {
    let mut p = Parser {
        rest: text.trim().trim_end_matches('=').as_bytes(),
        operations: 0,
        depth: 0,
    };
    let v = p.sum()?;
    p.spaces();
    (p.rest.is_empty() && p.operations > 0 && v.is_finite()).then_some(v)
}

/// Writes a result without the spare floating-point decimals.
pub fn format(v: f64, comma: bool) -> String {
    let v = if v == 0.0 { 0.0 } else { v };
    if v != 0.0 && !(1e-6..1e15).contains(&v.abs()) {
        return format!("{v:e}");
    }
    let digits = v.abs().max(1.0).log10() as usize + 1;
    let s = format!("{v:.*}", 15usize.saturating_sub(digits).min(10));
    let s = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        &s
    };
    if comma {
        s.replace('.', ",")
    } else {
        s.to_owned()
    }
}

struct Parser<'a> {
    rest: &'a [u8],
    operations: u32,
    depth: u32,
}

impl Parser<'_> {
    fn spaces(&mut self) {
        self.rest = self.rest.trim_ascii_start();
    }

    fn eat(&mut self, options: &[&str]) -> bool {
        self.spaces();
        for o in options {
            if let Some(r) = self.rest.strip_prefix(o.as_bytes()) {
                self.rest = r;
                return true;
            }
        }
        false
    }

    fn sum(&mut self) -> Option<f64> {
        let mut v = self.product()?;
        loop {
            if self.eat(&["+"]) {
                v += self.product()?;
            } else if self.eat(&["-", "−"]) {
                v -= self.product()?;
            } else {
                return Some(v);
            }
            self.operations += 1;
        }
    }

    fn product(&mut self) -> Option<f64> {
        let mut v = self.sign()?;
        loop {
            if self.eat(&["*", "×", "·"]) {
                v *= self.sign()?;
            } else if self.eat(&["/", "÷"]) {
                v /= self.sign()?;
            } else {
                return Some(v);
            }
            self.operations += 1;
        }
    }

    fn sign(&mut self) -> Option<f64> {
        let mut negative = false;
        while self.eat(&["-", "−"]) {
            negative = !negative;
        }
        let v = self.power()?;
        Some(if negative { -v } else { v })
    }

    fn power(&mut self) -> Option<f64> {
        let mut v = self.value()?;
        while self.eat(&["%"]) {
            v /= 100.0;
            self.operations += 1;
        }
        if self.eat(&["^", "**"]) {
            self.operations += 1;
            self.nested(|p| {
                let e = p.sign()?;
                v = v.powf(e);
                Some(v)
            })
        } else {
            Some(v)
        }
    }

    fn nested(&mut self, f: impl FnOnce(&mut Self) -> Option<f64>) -> Option<f64> {
        self.depth += 1;
        if self.depth > DEPTH {
            return None;
        }
        let v = f(self);
        self.depth -= 1;
        v
    }

    fn value(&mut self) -> Option<f64> {
        if self.eat(&["("]) {
            let v = self.nested(Self::sum)?;
            return self.eat(&[")"]).then_some(v);
        }
        self.spaces();
        let n = self
            .rest
            .iter()
            .take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b','))
            .count();
        let (number, rest) = self.rest.split_at(n);
        self.rest = rest;
        // A decimal comma or point is accepted; with two separators, it is not a number.
        std::str::from_utf8(number)
            .ok()?
            .replace(',', ".")
            .parse()
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculates() {
        for (text, expected) in [
            ("2+3*4", "14"),
            ("(2+3)*4 =", "20"),
            ("0.1+0.2", "0.3"),
            ("1,5 × 2", "3"),
            ("-2^2", "-4"),
            ("2^3^2", "512"),
            ("2^-1", "0.5"),
            ("15% * 80", "12"),
            ("10 - -4", "14"),
            ("1/3", "0.3333333333"),
            ("123456789*1000", "123456789000"),
        ] {
            let v = evaluate(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(format(v, false), expected, "{text}");
        }
        assert_eq!(format(0.5, true), "0,5");
    }

    #[test]
    fn does_not_mistake_names_for_operations() {
        for text in [
            "",
            "2024",
            "informe-2",
            "1/0",
            "2+",
            "a+b",
            "(1+2",
            "1.2.3+1",
            "=",
        ] {
            assert_eq!(evaluate(text), None, "{text}");
        }
        assert_eq!(evaluate(&"(".repeat(100_000)), None);
        assert_eq!(evaluate(&"2^".repeat(100_000)), None);
        assert!(evaluate(&format!("1{}", "+1".repeat(5_000))).is_some());
        assert!(evaluate(&format!("{}1+1", "-".repeat(5_000))).is_some());
    }
}
