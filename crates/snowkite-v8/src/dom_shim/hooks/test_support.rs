//! Run each declared hook's behavior check with a fresh fixture.

macro_rules! test_hooks {
    (setup_each $setup:block $(fn $name:ident($fixture:ident: &mut $fixture_ty:ty) $body:block)*) => {
        pub(super) type HookTest = (&'static str, fn());

        pub(super) mod cases {
            use super::*;

            $(
                pub(in super::super) fn $name() {
                    let mut fixture = $setup;
                    let $fixture: &mut $fixture_ty = &mut fixture;
                    $body
                }
            )*
        }

        #[test]
        fn registered_hooks_are_callable() {
            for &(name, check) in super::ALL {
                eprintln!("Checking {name}");
                check();
            }
        }
    };
}

pub(super) use test_hooks;
