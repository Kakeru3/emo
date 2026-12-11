use burn::tensor::Device;
use emo_training_data::{Kind, Spec, Stream};
use emo_training_model::{
    Profile,
    checkpoint::{Run, weight_hash},
    training,
};

#[test]
fn held_out_streams_cannot_change_a_training_session() {
    let device = Device::flex().autodiff();
    let mut trained = Run::new(Profile::Smoke, 713, &device).unwrap();
    trained.advance(&device).unwrap();
    let root = tempfile::tempdir().unwrap();
    let checkpoint = root.path().join("trained");
    trained.save(&checkpoint).unwrap();

    let mut control = Run::load(&checkpoint, &device).unwrap();
    control.advance(&device).unwrap();
    let expected_weights = weight_hash(&control.model);

    for history in [8, 9] {
        let mut subject = Run::load(&checkpoint, &device).unwrap();
        let mut held_out = Stream::new(Spec::standard(Kind::Long, history, 713)).unwrap();
        let prior_state = serde_json::to_vec(&subject.forward.save()).unwrap();
        let prior_weights = weight_hash(&subject.model);
        let prior_train_cursor = subject.stream.consumed();

        let result = training::window(
            subject.model.clone(),
            &mut subject.opt,
            &mut subject.forward,
            &mut held_out,
            subject.profile,
            subject.stage,
            &device,
        );
        assert!(
            matches!(result, Err(message) if message == "gradient updates require a training stream")
        );
        assert_eq!(held_out.consumed(), 0);
        assert_eq!(subject.stream.consumed(), prior_train_cursor);
        assert_eq!(
            serde_json::to_vec(&subject.forward.save()).unwrap(),
            prior_state
        );
        assert_eq!(weight_hash(&subject.model), prior_weights);

        // This update uses the restored nonempty AdamW moments and next training rows.
        subject.advance(&device).unwrap();
        assert_eq!(weight_hash(&subject.model), expected_weights);
    }
}
