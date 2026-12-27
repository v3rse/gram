//! Count the adapter's own GetText samples, including those before Core asks for a passage.
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};

use atspi_proxies::common::{StateSet, object_ref::ObjectRef};
use zbus::zvariant::ObjectPath;

use super::*;
use crate::addon::tests::PrivateBus;

struct Node {
    role: Role,
    parent: ObjectRefOwned,
    children: Vec<ObjectRefOwned>,
    focused: Option<bool>,
    switched: Arc<AtomicBool>,
}

#[zbus::interface(name = "org.a11y.atspi.Accessible")]
impl Node {
    fn get_role(&self) -> Role {
        self.role
    }

    fn get_state(&self) -> StateSet {
        match self.role {
            Role::Frame => State::Active.into(),
            Role::Entry => StateSet::new(State::Editable | State::Focused),
            Role::Text if self.focused == Some(self.switched.load(SeqCst)) => {
                StateSet::new(State::Editable | State::Focused)
            }
            _ => State::Editable.into(),
        }
    }

    fn get_children(&self) -> Vec<ObjectRefOwned> {
        self.children.clone()
    }

    fn get_interfaces(&self) -> InterfaceSet {
        Interface::Text.into()
    }

    #[zbus(property)]
    fn parent(&self) -> ObjectRefOwned {
        self.parent.clone()
    }
}

struct Text {
    value: &'static str,
    caret: Arc<AtomicBool>,
    samples: Arc<AtomicUsize>,
}

#[zbus::interface(name = "org.a11y.atspi.Text")]
impl Text {
    #[zbus(property)]
    fn character_count(&self) -> i32 {
        self.value.chars().count() as i32
    }

    #[zbus(property)]
    fn caret_offset(&self) -> i32 {
        i32::from(self.caret.load(SeqCst))
    }

    fn get_n_selections(&self) -> i32 {
        0
    }

    fn get_text(&self, _start: i32, _end: i32) -> &str {
        self.samples.fetch_add(1, SeqCst);
        self.value
    }
}

#[tokio::test]
async fn refresh_does_not_sample_the_newly_focused_editor() {
    check_switch(false).await;
}

#[tokio::test]
async fn validation_does_not_sample_a_different_active_block() {
    check_switch(true).await;
}

async fn check_switch(embedded: bool) {
    let bus = PrivateBus::start().expect("private test bus");
    let server = bus.connection().await;
    let atspi = Atspi {
        bus: bus.connection().await,
        address: String::new(),
    };
    let object = |path: &'static str| {
        ObjectRef::new_owned(
            server.unique_name().unwrap().clone(),
            ObjectPath::try_from(path).unwrap(),
        )
    };
    let [root, window, owner, first, second] =
        ["/app", "/window", "/owner", "/first", "/second"].map(object);
    let switched = Arc::new(AtomicBool::new(false));
    let samples = Arc::new(AtomicUsize::new(0));
    let parent = if embedded { &owner } else { &window };
    let fields = vec![first.clone(), second.clone()];
    for (id, role, parent, children, focused) in [
        (&root, Role::Application, &root, vec![window.clone()], None),
        (
            &window,
            Role::Frame,
            &root,
            if embedded {
                vec![owner.clone()]
            } else {
                fields.clone()
            },
            None,
        ),
        (&owner, Role::Entry, &window, fields, None),
        (
            &first,
            Role::Text,
            parent,
            vec![],
            (!embedded).then_some(false),
        ),
        (
            &second,
            Role::Text,
            parent,
            vec![],
            (!embedded).then_some(true),
        ),
    ] {
        server
            .object_server()
            .at(
                id.path().clone(),
                Node {
                    role,
                    parent: parent.clone(),
                    children,
                    focused,
                    switched: switched.clone(),
                },
            )
            .await
            .unwrap();
    }
    for (id, value) in [
        (&owner, "\u{fffc}\u{fffc}"),
        (&first, "One"),
        (&second, "Two"),
    ] {
        server
            .object_server()
            .at(
                id.path().clone(),
                Text {
                    value,
                    caret: switched.clone(),
                    samples: if id == &second {
                        samples.clone()
                    } else {
                        Arc::default()
                    },
                },
            )
            .await
            .unwrap();
    }

    let field = atspi
        .find_field(&root, window.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(field.object, first);
    atspi.refresh_blocks(&field).await.unwrap();
    atspi.validate(&field).await.unwrap();
    switched.store(true, SeqCst);
    if embedded {
        assert_eq!(atspi.validate(&field).await, Err(PlatformError::Changed));
    } else {
        assert_eq!(
            atspi.refresh_blocks(&field).await,
            Err(PlatformError::Changed)
        );
    }
    assert_eq!(samples.load(SeqCst), 0);

    // A separate, explicit lookup can now inspect the new target.
    assert_eq!(
        atspi
            .find_field(&root, window)
            .await
            .unwrap()
            .unwrap()
            .object,
        second
    );
    assert_eq!(samples.load(SeqCst), 1);
}
