use super::*;
fn make_family(plain: &Device, explicit_swap: bool) -> Family {
    let spec = Spec::standard(Kind::Long, 0, 713);
    let now = Stream::new(spec).unwrap().next().unwrap().input;
    let examples = std::array::from_fn(|i| {
        let target = if explicit_swap { 1 - i } else { i };
        let mut y = [None; 30];
        y[target] = Some(if target == 0 { 0.88 } else { 0.23 });
        Example {
            tick: 99,
            state: Tensor::zeros([1, 2048], plain),
            now: now.clone(),
            request: [Action::Eat, Action::Rest][i],
            targets: y,
            receipt: None,
            latent: (target == 1).then(|| Tensor::ones([1, 2048], plain) * 0.25),
        }
    });
    Family {
        ordinary: vec![],
        branches: vec![Pair {
            examples,
            swap: true,
        }],
        audit: Value::Null,
        controls: Controls::default(),
    }
}
#[test]
fn control_exchanges_asymmetric_body_and_latent_masks_with_their_targets() {
    let plain = Device::flex();
    plain.seed(9331);
    let parent = Model::new(Profile::Full, &plain);
    let fresh = || Arm {
        transition: parent.transition.clone().unfreeze().train(),
        opt: AdamWConfig::new().init(),
    };
    let mut trained_control = fresh();
    let mut explicit = fresh();
    let mut correct = fresh();
    let original = make_family(&plain, false);
    let reversed = make_family(&plain, true);
    let a = update(&parent, &mut trained_control, &original, true).unwrap();
    let b = update(&parent, &mut explicit, &reversed, false).unwrap();
    let c = update(&parent, &mut correct, &original, false).unwrap();
    assert_eq!(a.counts, b.counts);
    assert_eq!(a.sums, b.sums);
    assert_eq!(a.loss, b.loss);
    assert_eq!(a.counts, [2, 0, 0, 0, 0, 2048]);
    assert_eq!(a.counts, c.counts);
    let hash = |arm: &Arm| weight_hash(&model_for(&parent, arm));
    assert_eq!(hash(&trained_control), hash(&explicit));
    assert_ne!(hash(&trained_control), hash(&correct));

    // Both synthetic arms have the same IDs and step. Check the Burn writer and
    // reader together, then swap just the optimizer files and recompute their hashes.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let arms = [correct, trained_control];
    let (payloads, transition_adamw_sha256) = optimizer::save(&parent, path, &arms, 1).unwrap();
    let mut checkpoint = Chunk {
        registration_sha256: String::new(),
        parent_sha256: String::new(),
        trainer_sha256: String::new(),
        completed: 1,
        payloads,
        transition_adamw_sha256,
        weights: arms.each_ref().map(hash),
        frozen_reassembled_parent: [WEIGHTS.to_owned(), WEIGHTS.to_owned()],
        updates: vec![],
        controls: Controls::default(),
    };
    drop(arms);
    let restored = optimizer::load(&parent, path, &checkpoint).unwrap();
    assert_eq!(restored.each_ref().map(hash), checkpoint.weights);
    drop(restored);
    let first = path.join(PAYLOADS[1]);
    let second = path.join(PAYLOADS[3]);
    let temp = path.join("swap");
    fs::rename(&first, &temp).unwrap();
    fs::rename(&second, &first).unwrap();
    fs::rename(&temp, &second).unwrap();
    checkpoint.payloads.swap(1, 3);
    assert!(optimizer::load(&parent, path, &checkpoint).is_err());
}
