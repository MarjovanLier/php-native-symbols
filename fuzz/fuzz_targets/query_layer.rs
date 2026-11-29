#![no_main]
//! Fuzz the query layer (name resolution, callable methods, compatibility
//! reports and version diffs) with arbitrary names and versions. Nothing may
//! panic, and each query must agree with the simpler lookup it builds on.

use libfuzzer_sys::arbitrary::{self, Arbitrary};
use libfuzzer_sys::fuzz_target;
use php_native_symbols::{
    classes, compatibility_issue_at, compatibility_report_at, compatibility_window, constants,
    functions, is_callable_method, is_class, is_constant, is_function, is_method, methods,
    resolve_class, resolve_constant, resolve_function, symbol_changes_between, CompatibilityIssue,
    PhpVersion, SymbolChange, SymbolRef, VersionRangeError,
};

/// `known` swaps the junk names for real table rows (optionally upper-cased),
/// because random bytes almost never spell a real symbol and the known-symbol
/// paths would otherwise stay cold.
#[derive(Arbitrary, Debug)]
struct Input<'a> {
    name: &'a str,
    class: &'a str,
    method: &'a str,
    known: Option<(u16, u16, bool)>,
    target: (u8, u8, u8),
    from: (u8, u8, u8),
    to: (u8, u8, u8),
}

/// A real function, constant or class name picked by `index`, and a real
/// `(class, method)` row picked by `method_index`.
fn known_names(index: u16, method_index: u16) -> (&'static str, &'static str, &'static str) {
    let index = usize::from(index);
    let name = match index % 3 {
        0 => functions()
            .map(|(name, _)| name)
            .nth(index / 3 % functions().count()),
        1 => constants()
            .map(|(name, _)| name)
            .nth(index / 3 % constants().count()),
        _ => classes()
            .map(|(name, _)| name)
            .nth(index / 3 % classes().count()),
    };
    let (class, method, _) = methods()
        .nth(usize::from(method_index) % methods().count())
        .expect("the method table is not empty");
    (name.expect("the tables are not empty"), class, method)
}

fn version((major, minor, patch): (u8, u8, u8)) -> PhpVersion {
    PhpVersion::new(major, minor, patch)
}

fn change_version(change: &SymbolChange) -> PhpVersion {
    match *change {
        SymbolChange::Function(php_native_symbols::FunctionChange::Changed { version, .. })
        | SymbolChange::Constant(php_native_symbols::ConstantChange::Changed { version, .. })
        | SymbolChange::Class(php_native_symbols::ClassChange::Changed { version, .. })
        | SymbolChange::Method(php_native_symbols::MethodChange::Changed { version, .. }) => {
            version
        }
    }
}

fuzz_target!(|input: Input| {
    let target = version(input.target);
    let (name, class, method) = match input.known {
        Some((index, method_index, upper)) => {
            let (name, class, method) = known_names(index, method_index);
            if upper {
                (
                    name.to_uppercase(),
                    class.to_uppercase(),
                    method.to_uppercase(),
                )
            } else {
                (name.to_owned(), class.to_owned(), method.to_owned())
            }
        }
        None => (
            input.name.to_owned(),
            input.class.to_owned(),
            input.method.to_owned(),
        ),
    };
    let (name, class, method) = (name.as_str(), class.as_str(), method.as_str());

    // Resolution agrees with membership.
    assert_eq!(resolve_function(name).is_some(), is_function(name));
    assert_eq!(resolve_constant(name).is_some(), is_constant(name));
    assert_eq!(resolve_class(name).is_some(), is_class(name));
    // A declared method is always callable on its own class.
    if is_method(class, method) {
        assert!(is_callable_method(class, method));
    }

    // Unknown is reported exactly for names the tables do not hold.
    let symbols = [
        (SymbolRef::Function(name), is_function(name)),
        (SymbolRef::Constant(name), is_constant(name)),
        (SymbolRef::Class(name), is_class(name)),
        // Method refs resolve to declared methods only, not inherited ones.
        (
            SymbolRef::Method { class, method },
            is_method(class, method),
        ),
    ];
    for (symbol, known) in symbols {
        let unknown = matches!(
            compatibility_issue_at(symbol, target),
            Some(CompatibilityIssue::Unknown { .. })
        );
        assert_eq!(
            unknown, !known,
            "Unknown disagrees with lookup for {symbol:?}"
        );
    }

    // The report repeats the per-symbol issues in order and carries the window.
    let refs = symbols.map(|(symbol, _)| symbol);
    let report = compatibility_report_at(refs, target);
    let expected: Vec<_> = refs
        .iter()
        .filter_map(|&symbol| compatibility_issue_at(symbol, target))
        .collect();
    assert_eq!(report.target, target);
    assert_eq!(report.issues, expected);
    assert_eq!(report.window, compatibility_window(refs));
    // When every known symbol is present at the target, the window allows it.
    let all_present = report.issues.iter().all(|issue| {
        matches!(
            issue,
            CompatibilityIssue::Unknown { .. } | CompatibilityIssue::DeprecatedSince { .. }
        )
    });
    if all_present {
        assert!(report.window.contains(target));
    }

    // A reversed range is an error; a forward range only yields events in (from, to].
    let (from, to) = (version(input.from), version(input.to));
    match symbol_changes_between(from, to) {
        Err(VersionRangeError::Reversed { from: f, to: t }) => {
            assert!(from > to);
            assert_eq!((f, t), (from, to));
        }
        Ok(changes) => {
            assert!(from <= to);
            for change in changes {
                let at = change_version(&change);
                assert!(
                    from < at && at <= to,
                    "{change:?} outside ({from:?}, {to:?}]"
                );
            }
        }
    }
});
