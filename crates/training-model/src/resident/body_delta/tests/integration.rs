use super::*;
use crate::{Forward, Model, Profile, RecurrentPass, bounded, checkpoint, values};
use burn::module::Param;
use burn::nn::LinearConfig;
use burn::tensor::{Device, Tensor};
use cycle_encoder::{
    digest,
    model::{Encoder, Mode},
    source::CycleStream,
};
use emo_training_data::{ObservedWorld, Split};

#[test]
fn validate_specs_without_opening_generators() {
    for (kind, limit) in [(Kind::Short, 1000), (Kind::Long, 40)] {
        for history in 0..limit {
            let spec = Spec::standard(kind, history, 713);
            let train = history % 10 < 8;
            assert_eq!(check_spec(spec).is_ok(), train);
            assert_eq!(spec.split() == Split::Train, train);
            assert!(
                check_spec(Spec {
                    dataset_seed: 714,
                    ..spec
                })
                .is_err()
            );
            for ticks in [0, 1, spec.ticks - 1, spec.ticks + 1, u64::MAX] {
                assert!(check_spec(Spec { ticks, ..spec }).is_err());
            }
        }
        for history in [limit, limit + 1, u32::MAX] {
            assert!(check_spec(Spec::standard(kind, history, 713)).is_err());
        }
        let spec = Spec::standard(kind, 1, 713);
        let last = spec.ticks - 10;
        assert!(life::check_origin(spec, last, last * 100).is_ok());
        assert!(life::check_origin(spec, last + 1, (last + 1) * 100).is_err());
        assert!(life::check_origin(spec, u64::MAX, 0).is_err());
        assert!(life::check_origin(spec, 0, 0).is_err());
    }
}

#[test]
fn unsupported_models_fail_before_the_first_recurrent_step() {
    let d = Device::flex();
    let projection = || LinearConfig::new(32, 128).init(&d);
    assert!(Parent::new(Model::new(Profile::Full, &d)).is_err());
    assert!(Parent::new(Model::with_encoder(Profile::Smoke, projection(), &d)).is_err());
    let train = d.clone().autodiff();
    assert!(
        Parent::new(Model::with_encoder(
            Profile::Full,
            LinearConfig::new(32, 128).init(&train),
            &train
        ))
        .is_err()
    );
    let mut model = Model::with_encoder(Profile::Full, projection(), &d);
    model.encoder.weight = Param::from_tensor(Tensor::full([32, 128], f32::NAN, &d));
    assert!(Parent::new(model).is_err());
}

#[test]
fn future_is_dropped_and_origin_identifiers_never_reach_the_head() {
    let mut a = CycleStream::new(spec()).unwrap();
    let mut b = CycleStream::new(spec()).unwrap();
    let (mut row, snapshot) = b.next().unwrap().unwrap();
    assert!(row.future[0].observed.is_some());
    for label in &mut row.future {
        label.observed = None;
        label.offset_ticks = u64::MAX;
    }
    let left = life::Present::from(a.next().unwrap().unwrap());
    let right = life::Present::from((row, snapshot));
    assert_eq!((left.tick, left.sim_ms), (right.tick, right.sim_ms));
    assert_eq!(left.input, right.input);
    assert_eq!(left.verified.snapshot(), right.verified.snapshot());
    assert!(right.check(spec(), 1).is_ok());
    assert!(right.check(spec(), 2).is_err());
    assert!(
        right
            .check(
                Spec {
                    history: 21,
                    ..spec()
                },
                1
            )
            .is_err()
    );
    let mut head = initial();
    head.rows[0].k = 1;
    head.rows[0].w[0] = 0.1;
    let a = synthetic(&head, 1, body(&left.input), [[None; 2]; 2]);
    let mut b = synthetic(&head, 765, body(&right.input), [[Some(0); 2]; 2]);
    b.forecast.spec.history = 22;
    b.forecast.source_sha256 = "9".repeat(64);
    assert_eq!(a.forecast.predictions, b.forecast.predictions);
}

struct Reference {
    stream: CycleStream,
    world: ObservedWorld,
    state: Forward,
}

struct Expected {
    parent: [[f32; 30]; 2],
    transitions: [Vec<f32>; 2],
    input: Observation,
    source: String,
    state: String,
}

impl Reference {
    fn advance(&mut self, model: &Model, tick: u64) -> Expected {
        let d = Device::flex();
        let (row, snapshot) = self.stream.next().unwrap().unwrap();
        assert_eq!((row.tick, row.sim_ms), (tick, tick * 100));
        let input = self.world.advance(None).unwrap();
        assert_eq!(self.world.tick(), tick);
        assert_eq!(row.input, input);
        let encoded = Encoder::encode_with(&model.encoder, &snapshot, Mode::MaskCurrentReceipt, &d)
            .unwrap()
            .vector();
        assert_eq!(&values(encoded.clone())[508..510], &[0., 0.]);
        self.state
            .step_encoded(&RecurrentPass::inference(model, &d), encoded);
        let h = self.state.joint();
        let tensors =
            [Action::Eat, Action::Rest].map(|action| model.transition(h.clone(), action, &d));
        let transitions = tensors.each_ref().map(|t| values(t.clone()));
        let parent = tensors.map(|t| {
            let raw = model.predictions(h.clone(), t);
            values(bounded::readout(raw, &input, &d))
                .try_into()
                .unwrap()
        });
        Expected {
            parent,
            transitions,
            input,
            source: snapshot.snapshot().source_digest.clone(),
            state: digest(&self.state.save()),
        }
    }

    fn check_branches(&self, example: &Example, counts: &mut [Counts; 4]) {
        let f = example.forecast();
        for (i, request) in [Action::Eat, Action::Rest].into_iter().enumerate() {
            let mut world = self.world.clone();
            let trace = &example.traces()[i];
            assert_eq!(trace.request, request);
            for j in 0..10 {
                let expected = world
                    .advance(if j == 0 { Some(request) } else { None })
                    .unwrap();
                assert_eq!(world.tick(), f.tick + j + 1);
                assert_eq!(trace.observations[j as usize], expected);
                if j == 0 {
                    assert_eq!(expected.action, request);
                }
                if j == 9 {
                    for (axis, value) in [expected.nutrition, expected.fatigue]
                        .into_iter()
                        .enumerate()
                    {
                        let row = &mut counts[2 * i + axis];
                        let known = f.current[axis].is_some();
                        row.missing_current += usize::from(!known);
                        row.missing_endpoint += usize::from(value.is_none());
                        if known && value.is_some() {
                            row.valid += 1;
                            row.updated = true;
                        }
                    }
                }
            }
        }
    }
}

impl Expected {
    fn check(&self, issued: &Issued<'_>, tick: u64, initial: bool) {
        let f = issued.forecast();
        assert_eq!((f.spec, f.tick, f.sim_ms), (spec(), tick, tick * 100));
        assert_eq!(f.source_sha256, self.source);
        assert_eq!(f.forward_sha256, self.state);
        assert_eq!(f.observed_action, self.input.action);
        assert_eq!(f.current, [self.input.nutrition, self.input.fatigue]);
        for (i, request) in [Action::Eat, Action::Rest].into_iter().enumerate() {
            let pred = &f.predictions[i];
            assert_eq!(pred.request, request);
            assert_eq!(self.transitions[i].len(), 2048);
            assert_eq!(pred.features[16..].len(), 2048);
            for (j, &t) in self.transitions[i].iter().enumerate() {
                assert_eq!(
                    pred.features[16 + j].to_bits(),
                    (t / 2048.).to_bits(),
                    "起点 {tick}、要求 {request:?}、遷移の成分 {j}"
                );
            }
            let expected = self.parent[i].map(f32::to_bits);
            assert_eq!(pred.parent.map(f32::to_bits), expected);
            let actual = pred.values.map(f32::to_bits);
            assert_eq!(actual[2..], expected[2..]);
            for (axis, value) in f.current.into_iter().enumerate() {
                if let Some(n) = value {
                    assert!(pred.change[axis].is_some());
                    if initial {
                        assert_eq!(actual[axis], (f32::from(n) / 1000.).to_bits());
                    }
                } else {
                    assert!(pred.change[axis].is_none());
                    assert_eq!(actual[axis], expected[axis]);
                }
            }
        }
    }
}

fn check_and_observe(
    life: &Life<'_>,
    head: &Head,
    restored: &Head,
    expected: &Expected,
    tick: u64,
) -> Example {
    let inspection = (expected.state.clone(), tick, tick);
    assert_eq!(life.inspect(), inspection);
    let issue = life.issue(head).unwrap();
    expected.check(&issue, tick, tick <= 10);
    let reverse = life.issue_in_order(head, true).unwrap();
    let after_restore = life.issue(restored).unwrap();
    for other in [reverse, after_restore] {
        assert_eq!(other.forecast(), issue.forecast());
        for (left, right) in issue
            .forecast()
            .predictions
            .iter()
            .zip(&other.forecast().predictions)
        {
            assert_eq!(
                left.values.map(f32::to_bits),
                right.values.map(f32::to_bits)
            );
        }
    }
    assert_eq!(life.inspect(), inspection);
    let example = issue.observe().unwrap();
    assert_eq!(life.inspect(), inspection);
    example
}

fn update_and_resume(
    parent: &Parent,
    head: &mut Head,
    restored: &mut Head,
    examples: &[Example],
    counts: [Counts; 4],
) {
    let before = head.save().unwrap();
    let weights = head.rows.each_ref().map(|row| row.w.clone());
    let report = head.update(examples).unwrap();
    assert!(report.updated);
    assert_eq!(report.rows, counts);
    assert_eq!(report.valid, counts.iter().map(|r| r.valid).sum::<usize>());
    assert_eq!(report, restored.update(examples).unwrap());
    let after = head.save().unwrap();
    assert_ne!(before, after);
    assert!(head.rows.iter().zip(weights).any(|(row, old)| row.w != old));
    assert_eq!(restored.save().unwrap(), after);
    assert!(head.update(examples).is_err());
    assert_eq!(head.save().unwrap(), after);
    assert_eq!(
        checkpoint::weight_hash(&parent.model),
        parent.weights_sha256()
    );
    eprintln!("Train Short 61 更新後の有効数と欠測数 {:?}", report.rows);
}

#[test]
fn full_flex_parent_twenty_origins_forty_traces_two_updates_and_bitwise_replay() {
    let parent = Parent::untrained().unwrap();
    assert_eq!(
        checkpoint::weight_hash(&parent.model),
        parent.weights_sha256()
    );
    let mut head = Head::new(&parent);
    let mut life = Life::new(&parent, spec()).unwrap();
    assert!(life.issue(&head).is_err());
    let mut reference = Reference {
        stream: CycleStream::new(spec()).unwrap(),
        world: ObservedWorld::new(spec()).unwrap(),
        state: Forward::new(Profile::Full, &Device::flex()),
    };
    let mut expected = Vec::new();
    for first in [1, 11] {
        let saved = head.save().unwrap();
        let mut restored = Head::restore(&parent, &saved.bytes, &saved.sha256).unwrap();
        let mut counts = [Counts::default(); 4];
        let mut batch = Vec::new();
        for tick in first..first + 10 {
            assert_eq!(life.advance().unwrap(), tick);
            if tick == 1 {
                let wrong = Head::zero(&"0".repeat(64));
                assert!(life.issue(&wrong).is_err());
            }
            let origin = reference.advance(&parent.model, tick);
            let example = check_and_observe(&life, &head, &restored, &origin, tick);
            reference.check_branches(&example, &mut counts);
            assert_eq!(example.forecast().parent_sha256, parent.weights_sha256());
            assert_eq!(example.forecast().head_sha256, saved.sha256);
            batch.push(example);
            expected.push(origin);
        }
        update_and_resume(&parent, &mut head, &mut restored, &batch, counts);
        let current = life.issue(&head).unwrap();
        expected.last().unwrap().check(&current, first + 9, false);
        assert_eq!(
            life.issue(&restored).unwrap().forecast(),
            current.forecast()
        );
    }
    assert_eq!(expected.len(), 20);
    let mut replay = Life::new(&parent, spec()).unwrap();
    for (index, origin) in expected.iter().enumerate() {
        let tick = replay.advance().unwrap();
        assert_eq!(tick, index as u64 + 1);
        let issued = replay.issue(&head).unwrap();
        let frozen = replay.issue(&head).unwrap().into_forecast();
        assert_eq!(&frozen, issued.forecast());
        origin.check(&issued, tick, false);
        if tick == 1 {
            assert_eq!(issued.forecast().change_age, None);
        }
    }
    assert_eq!(
        checkpoint::weight_hash(&parent.model),
        parent.weights_sha256()
    );
    eprintln!("Train Short 61 親の他28出力は20起点×2要求で更新前後各1120値がビット一致");
}

#[test]
fn projection_type_and_bias_dimensions_are_not_converted() {
    let d = Device::flex();
    let model = || Model::with_encoder(Profile::Full, LinearConfig::new(32, 128).init(&d), &d);
    let mut double = model();
    double.encoder.weight =
        Param::from_tensor(Tensor::<2>::zeros([32, 128], &d).cast(burn::tensor::FloatDType::F64));
    assert!(Parent::new(double).is_err());
    let mut wrong = model();
    wrong.encoder.bias = Some(Param::from_tensor(Tensor::zeros([127], &d)));
    assert!(Parent::new(wrong).is_err());
}
