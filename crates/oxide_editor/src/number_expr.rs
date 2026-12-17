//! Math in the numeric fields, as in Unreal: a field accepts an expression
//! and keeps its result.
//!
//! - Numbers with a decimal point or a decimal comma (`1.5`, `1,5`).
//! - `+ - * / %` (remainder), `^` (power), parentheses, a sign in front.
//! - An optional `=` in front, as in a spreadsheet: `=2*3+1`.
//! - Relative changes of the current value: `+=0.5`, `-=2`, `*=1.5`, `/=4`.
//! - The other components of the same vector by name (`x`, `y`, `z`, `w`):
//!   `x*2` in the Y field of a location, `z` in the X field of a scale. The
//!   values are those shown in the panel (degrees for rotations).
//! - Constants `pi`, `tau`, `e`; functions `sqrt`, `abs`, `round`, `floor`,
//!   `ceil`, `sin`, `cos`, `tan` (degrees), `min(a, b)`, `max(a, b)` (`;` also
//!   separates the arguments; inside them a comma is never a decimal comma).
//!
//! Spaces are ignored, letters are case insensitive. A trailing degree sign is
//! dropped. Text that is not a valid expression gives `None`: the field keeps
//! its value.

/// The value of `text`. `current` is the value of the field (for `+=` and the
/// like), `vars` the other components that can be named.
pub fn evaluate(text: &str, current: f64, vars: &[(&str, f64)]) -> Option<f64> {
    let text = text.trim().trim_end_matches('°').trim();
    let text = text.strip_prefix('=').unwrap_or(text).trim();
    let relative = ['+', '-', '*', '/'].into_iter().find_map(|op| text.strip_prefix(op).and_then(|rest| rest.trim_start().strip_prefix('=')).map(|rest| (op, rest)));
    let value = match relative {
        Some((op, rest)) => {
            let operand = parse(rest, vars)?;
            match op {
                '+' => current + operand,
                '-' => current - operand,
                '*' => current * operand,
                _ => current / operand,
            }
        }
        None => parse(text, vars)?,
    };
    value.is_finite().then_some(value)
}

fn parse(text: &str, vars: &[(&str, f64)]) -> Option<f64> {
    let tokens = tokenize(text)?;
    if tokens.is_empty() {
        return None;
    }
    let mut parser = Parser { tokens: &tokens, at: 0, vars };
    let value = parser.sum()?;
    (parser.at == tokens.len()).then_some(value)
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    Name(String),
    Op(char),
    Open,
    Close,
    /// Between the arguments of a function.
    Comma,
}

fn tokenize(text: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    // For each open parenthesis: whether it holds the arguments of a function
    // (there a comma separates them; elsewhere it is a decimal comma).
    let mut groups: Vec<bool> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let in_arguments = groups.last().copied().unwrap_or(false);
            let mut number = String::new();
            while let Some(&c) = chars.get(i) {
                let decimal_comma = c == ',' && !in_arguments && !number.contains('.') && chars.get(i + 1).is_some_and(char::is_ascii_digit);
                if c.is_ascii_digit() || (c == '.' && !number.contains('.')) || decimal_comma {
                    number.push(if decimal_comma { '.' } else { c });
                    i += 1;
                } else if (c == 'e' || c == 'E') && !number.contains('e') && exponent_follows(&chars[i + 1..]) {
                    // An exponent: 1e-3.
                    number.push('e');
                    number.push(chars[i + 1]);
                    i += 2;
                } else {
                    break;
                }
            }
            tokens.push(Token::Number(number.parse().ok()?));
        } else if c.is_alphabetic() || c == '_' {
            let mut name = String::new();
            while let Some(&c) = chars.get(i).filter(|c| c.is_alphanumeric() || **c == '_') {
                name.push(c.to_ascii_lowercase());
                i += 1;
            }
            tokens.push(Token::Name(name));
        } else {
            tokens.push(match c {
                '+' | '-' | '*' | '/' | '%' | '^' => Token::Op(c),
                '×' => Token::Op('*'),
                '÷' => Token::Op('/'),
                '(' => {
                    groups.push(matches!(tokens.last(), Some(Token::Name(_))));
                    Token::Open
                }
                ')' => {
                    groups.pop();
                    Token::Close
                }
                ',' | ';' => Token::Comma,
                _ => return None,
            });
            i += 1;
        }
    }
    Some(tokens)
}

/// After an `e`: digits, or a sign and digits.
fn exponent_follows(rest: &[char]) -> bool {
    match rest {
        [digit, ..] if digit.is_ascii_digit() => true,
        ['+' | '-', digit, ..] => digit.is_ascii_digit(),
        _ => false,
    }
}

struct Parser<'a> {
    tokens: &'a [Token],
    at: usize,
    vars: &'a [(&'a str, f64)],
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn eat(&mut self, token: &Token) -> bool {
        let found = self.peek() == Some(token);
        if found {
            self.at += 1;
        }
        found
    }

    fn sum(&mut self) -> Option<f64> {
        let mut value = self.product()?;
        loop {
            if self.eat(&Token::Op('+')) {
                value += self.product()?;
            } else if self.eat(&Token::Op('-')) {
                value -= self.product()?;
            } else {
                return Some(value);
            }
        }
    }

    fn product(&mut self) -> Option<f64> {
        let mut value = self.unary()?;
        loop {
            if self.eat(&Token::Op('*')) {
                value *= self.unary()?;
            } else if self.eat(&Token::Op('/')) {
                value /= self.unary()?;
            } else if self.eat(&Token::Op('%')) {
                value %= self.unary()?;
            } else {
                return Some(value);
            }
        }
    }

    fn unary(&mut self) -> Option<f64> {
        if self.eat(&Token::Op('-')) {
            return Some(-self.unary()?);
        }
        if self.eat(&Token::Op('+')) {
            return self.unary();
        }
        self.power()
    }

    /// `^` binds tighter than a sign on its left (`-2^2` is -4) and goes right to left.
    fn power(&mut self) -> Option<f64> {
        let base = self.atom()?;
        if self.eat(&Token::Op('^')) {
            return Some(base.powf(self.unary()?));
        }
        Some(base)
    }

    fn atom(&mut self) -> Option<f64> {
        match self.peek()?.clone() {
            Token::Number(value) => {
                self.at += 1;
                Some(value)
            }
            Token::Open => {
                self.at += 1;
                let value = self.sum()?;
                self.eat(&Token::Close).then_some(value)
            }
            Token::Name(name) => {
                self.at += 1;
                if self.eat(&Token::Open) {
                    let mut args = vec![self.sum()?];
                    while self.eat(&Token::Comma) {
                        args.push(self.sum()?);
                    }
                    if !self.eat(&Token::Close) {
                        return None;
                    }
                    return call(&name, &args);
                }
                if let Some((_, value)) = self.vars.iter().find(|(var, _)| var.eq_ignore_ascii_case(&name)) {
                    return Some(*value);
                }
                match name.as_str() {
                    "pi" => Some(std::f64::consts::PI),
                    "tau" => Some(std::f64::consts::TAU),
                    "e" => Some(std::f64::consts::E),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

fn call(name: &str, args: &[f64]) -> Option<f64> {
    let one = || (args.len() == 1).then(|| args[0]);
    let two = || (args.len() == 2).then(|| (args[0], args[1]));
    match name {
        "sqrt" => one().map(f64::sqrt),
        "abs" => one().map(f64::abs),
        "round" => one().map(f64::round),
        "floor" => one().map(f64::floor),
        "ceil" => one().map(f64::ceil),
        "sin" => one().map(|degrees| degrees.to_radians().sin()),
        "cos" => one().map(|degrees| degrees.to_radians().cos()),
        "tan" => one().map(|degrees| degrees.to_radians().tan()),
        "min" => two().map(|(a, b)| a.min(b)),
        "max" => two().map(|(a, b)| a.max(b)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(text: &str) -> Option<f64> {
        evaluate(text, 10., &[("x", 2.), ("y", -3.), ("z", 0.5)])
    }

    #[test]
    fn plain_numbers() {
        assert_eq!(eval("1.5"), Some(1.5));
        assert_eq!(eval(" 1,5 "), Some(1.5));
        assert_eq!(eval("-0.25"), Some(-0.25));
        assert_eq!(eval(".5"), Some(0.5));
        assert_eq!(eval("90°"), Some(90.));
        assert_eq!(eval("1e3"), Some(1000.));
        assert_eq!(eval("2.5e-1"), Some(0.25));
    }

    #[test]
    fn arithmetic_with_precedence() {
        assert_eq!(eval("2*3+1"), Some(7.));
        assert_eq!(eval("2*(3+1)"), Some(8.));
        assert_eq!(eval("=1.5*2"), Some(3.));
        assert_eq!(eval("10/4"), Some(2.5));
        assert_eq!(eval("7%3"), Some(1.));
        assert_eq!(eval("2^3^2"), Some(512.));
        assert_eq!(eval("-2^2"), Some(-4.));
        assert_eq!(eval("--3"), Some(3.));
        assert_eq!(eval("1 + 2 * 3 - 4 / 2"), Some(5.));
        assert_eq!(eval("1,5*2"), Some(3.));
        assert_eq!(eval("3×2÷4"), Some(1.5));
    }

    #[test]
    fn relative_changes_like_unreal() {
        assert_eq!(eval("+=0.5"), Some(10.5));
        assert_eq!(eval("-= 2"), Some(8.));
        assert_eq!(eval("*=1.5"), Some(15.));
        assert_eq!(eval("/=4"), Some(2.5));
        assert_eq!(eval("+=x*2"), Some(14.));
    }

    #[test]
    fn the_other_axes_by_name() {
        assert_eq!(eval("x*2"), Some(4.));
        assert_eq!(eval("X+Y"), Some(-1.));
        assert_eq!(eval("=z*4"), Some(2.));
        assert_eq!(eval("w"), None);
    }

    #[test]
    fn functions_and_constants() {
        assert_eq!(eval("sqrt(16)"), Some(4.));
        assert_eq!(eval("max(1, 2.5)"), Some(2.5));
        assert_eq!(eval("min(1.5; 2)"), Some(1.5));
        // Inside a function a comma separates the arguments.
        assert_eq!(eval("max(1,5)"), Some(5.));
        assert_eq!(eval("abs(y)"), Some(3.));
        assert!((eval("sin(30)").unwrap() - 0.5).abs() < 1e-12);
        assert!((eval("pi").unwrap() - std::f64::consts::PI).abs() < 1e-12);
        assert_eq!(eval("round(2.6)+floor(1.9)+ceil(0.1)"), Some(5.));
    }

    #[test]
    fn invalid_text_keeps_the_value() {
        for text in ["", "abc", "2*", "(1+2", "1+2)", "1/0", "sqrt(-1)", "max(1)", "=", "+=", "1..2", "2 3"] {
            assert_eq!(eval(text), None, "{text:?}");
        }
    }
}
