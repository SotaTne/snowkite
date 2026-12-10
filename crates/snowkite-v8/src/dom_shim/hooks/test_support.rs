//! Run each declared hook's behavior check with a fresh fixture.

macro_rules! test_hooks {
    (fixture $fixture_ty:ty = $setup:expr; $(fn $name:ident($fixture:ident) $body:block)*) => {
        pub(super) type HookTest = (&'static str, fn(&mut $fixture_ty));

        pub(super) mod cases {
            use super::*;

            $(
                pub(in super::super) fn $name($fixture: &mut $fixture_ty) $body
            )*
        }

        #[test]
        fn registered_hooks_are_callable() {
            for &(name, check) in super::ALL {
                eprintln!("Checking {name}");
                check(&mut $setup);
            }
        }
    };
}

pub(super) use test_hooks;
