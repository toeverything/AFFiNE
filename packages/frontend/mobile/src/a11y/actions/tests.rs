use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
    AccessibilityTree, PlatformAccessibility,
};

use super::InMemoryPlatformAccessibility;

fn sample_tree() -> AccessibilityTree {
    let mut nodes = BTreeMap::new();
    nodes.insert(
        "app.root".to_string(),
        AccessibilityNode {
            id: "app.root".to_string(),
            role: AccessibilityRole::Application,
            name: "AFFiNE Mobile".to_string(),
            value: None,
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: 0.0,
                y: 0.0,
                width: 390.0,
                height: 844.0,
            },
            children: vec!["mobile.home.doc.1".to_string()],
        },
    );
    nodes.insert(
        "mobile.home.doc.1".to_string(),
        AccessibilityNode {
            id: "mobile.home.doc.1".to_string(),
            role: AccessibilityRole::Button,
            name: "Architecture Notes".to_string(),
            value: Some("Updated today".to_string()),
            state: AccessibilityState::default(),
            focused: false,
            bounds: AccessibilityBounds {
                x: 16.0,
                y: 120.0,
                width: 358.0,
                height: 52.0,
            },
            children: Vec::new(),
        },
    );
    AccessibilityTree {
        root_id: "app.root".to_string(),
        nodes,
    }
}

#[test]
fn in_memory_a11y_publish_dedups_equal_trees_and_republishes_changes() {
    let mut sink = InMemoryPlatformAccessibility::new();
    let baseline = sample_tree();
    assert_eq!(sink.publish_count(), 0);
    assert!(sink.latest_tree().is_none());

    // First publish stores the tree and increments the count.
    sink.publish_tree(&baseline);
    assert_eq!(sink.publish_count(), 1);
    assert_eq!(sink.latest_tree().as_ref(), Some(&baseline));

    // Identical steady-state frames skip redundant clones and publishes.
    for _ in 0..60 {
        sink.publish_tree(&baseline);
    }
    assert_eq!(sink.publish_count(), 1);
    assert_eq!(sink.latest_tree().as_ref(), Some(&baseline));

    // Any node field or structural mutation triggers a fresh publish.
    let mutations: [(&str, fn(&mut AccessibilityTree)); 6] = [
        ("node label change", |tree| {
            tree.nodes.get_mut("mobile.home.doc.1").unwrap().name = "Updated Title".to_string();
        }),
        ("node bounds.y change", |tree| {
            tree.nodes.get_mut("mobile.home.doc.1").unwrap().bounds.y += 12.5;
        }),
        ("node value change", |tree| {
            tree.nodes.get_mut("mobile.home.doc.1").unwrap().value = Some("Pinned".to_string());
        }),
        ("node focus change", |tree| {
            tree.nodes.get_mut("mobile.home.doc.1").unwrap().focused = true;
        }),
        ("node state change", |tree| {
            tree.nodes
                .get_mut("mobile.home.doc.1")
                .unwrap()
                .state
                .selected = true;
        }),
        ("child structure change", |tree| {
            tree.nodes
                .get_mut("app.root")
                .unwrap()
                .children
                .push("mobile.home.doc.2".to_string());
            tree.nodes.insert(
                "mobile.home.doc.2".to_string(),
                AccessibilityNode {
                    id: "mobile.home.doc.2".to_string(),
                    role: AccessibilityRole::Button,
                    name: "Second Doc".to_string(),
                    value: None,
                    state: AccessibilityState::default(),
                    focused: false,
                    bounds: AccessibilityBounds {
                        x: 16.0,
                        y: 180.0,
                        width: 358.0,
                        height: 52.0,
                    },
                    children: Vec::new(),
                },
            );
        }),
    ];

    let mut current = baseline;
    let mut expected_count = 1usize;
    for (case, mutate) in mutations {
        mutate(&mut current);
        sink.publish_tree(&current);
        expected_count += 1;
        assert_eq!(
            sink.publish_count(),
            expected_count,
            "expected publish on {case}"
        );
        assert_eq!(
            sink.latest_tree().as_ref(),
            Some(&current),
            "expected latest_tree update on {case}"
        );

        // Repeating the mutated snapshot stays deduplicated.
        sink.publish_tree(&current);
        assert_eq!(
            sink.publish_count(),
            expected_count,
            "expected dedup after {case}"
        );
    }
}
