use burn::module::{Module, ModuleVisitor, Param};
use burn::nn::{Gru, GruConfig, loss::HuberLossConfig};
use burn::optim::{AdamWConfig, GradientsParams, ModuleOptimizer};
use burn::tensor::{Device, Tensor};
use std::fs;

#[derive(Module, Debug)]
struct Three {
    cells: [Gru; 3],
}

impl Three {
    fn new(d: &Device) -> Self {
        Self {
            cells: std::array::from_fn(|_| GruConfig::new(2, 2, true).init(d)),
        }
        .train()
    }
}
fn leaves<const D: usize>(v: Tensor<D>) -> Vec<f32> {
    v.into_data().try_to_vec::<f32>().unwrap()
}
fn scal(v: Tensor<1>) -> f32 {
    v.into_scalar::<f32>()
}
fn train_step(model: Three, opt: &mut ModuleOptimizer, d: &Device, target: f32) -> (Three, f32) {
    let mut h: [Tensor<2>; 3] = std::array::from_fn(|_| Tensor::zeros([1, 2], d));
    let mut counts = [0; 3];
    for t in 1..=12 {
        let old = h.clone();
        for k in 0..3 {
            let rate = [1, 2, 6][k];
            if t % rate != 0 {
                continue;
            }
            let x = Tensor::from_floats([[0.2, t as f32 * 0.03]], d);
            let x =
                x + (old[(k + 1) % 3].clone().detach() + old[(k + 2) % 3].clone().detach()) * 0.1;
            let prev = if counts[k] > 0 && counts[k] % 3 == 0 {
                old[k].clone().detach()
            } else {
                old[k].clone()
            };
            let u = model.cells[k].forward(x.reshape([1, 1, 2]), Some(prev.clone()));
            h[k] = prev * 0.5 + u.reshape([1, 2]).tanh() * 0.5;
            counts[k] += 1;
        }
    }
    assert_eq!(counts, [12, 6, 2]);
    let prediction = h.into_iter().reduce(|a, b| a + b).unwrap();
    let mask = Tensor::from_floats([[1., 0.]], d);
    let y = Tensor::from_floats([[target, 100.]], d);
    let loss = (HuberLossConfig::new(1.)
        .init()
        .forward_no_reduction(prediction, y)
        * mask.clone())
    .sum()
        / mask.sum().clamp_min(1.);
    let value = scal(loss.clone());
    let grads = GradientsParams::from_grads(loss.backward(), &model);
    (opt.step(0.005, model, grads), value)
}
struct Weights(Vec<f32>);
impl ModuleVisitor for Weights {
    fn visit_float<const D: usize>(&mut self, p: &Param<Tensor<D>>) {
        self.0.extend(leaves(p.val()));
    }
}
fn weights(m: &Three) -> Vec<f32> {
    let mut w = Weights(Vec::new());
    m.visit(&mut w);
    w.0
}
fn controls(d: &Device) {
    let a = Tensor::<1>::from_floats([0.5, 0.5], d).require_grad();
    let other = Tensor::from_floats([0.4, 0.4], d).require_grad();
    let old = Tensor::from_floats([0.2, 0.2], d).require_grad();
    let cut = (old.clone() * 2.0).detach();
    assert_eq!(leaves(cut.clone()), vec![0.4, 0.4]);
    let pred = a.clone() + (other.clone() * 2.).detach() + cut;
    let mut gradients = (HuberLossConfig::new(1.)
        .init()
        .forward_no_reduction(pred, Tensor::from_floats([1.2, 99.], d))
        * Tensor::from_floats([1.0, 0.0], d))
    .sum()
    .backward();
    let g = leaves(a.grad_remove(&mut gradients).unwrap());
    assert!((g[0] - 0.5).abs() < 1e-5 && g[1] == 0.0);
    assert!(other.grad(&gradients).is_none() && old.grad(&gradients).is_none());
    println!(
        "mask gradient {:?}; cross-group and pre-window gradients absent; carried value 0.4",
        g
    );
}
fn main() {
    let d = Device::flex().autodiff();
    d.seed(713);
    let mode = std::env::args().nth(1).unwrap();
    let mut model = Three::new(&d);
    let mut opt = AdamWConfig::new().init();
    if mode == "write" {
        controls(&d);
        let before = weights(&model);
        let (new_model, loss) = train_step(model, &mut opt, &d, 0.7);
        model = new_model;
        let diff = weights(&model)
            .into_iter()
            .zip(before)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(diff > 0.);
        println!("first observed loss {loss}; max weight change {diff}");
        model.clone().save_file("model").unwrap();
        opt.save("adam").unwrap();
    } else {
        model = model.load_file("model");
        if mode == "resume" {
            opt = opt.load("adam").unwrap();
        }
    }
    let (after, loss) = train_step(model, &mut opt, &d, -0.3);
    let v = weights(&after);
    let bytes = v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
    if mode == "write" {
        fs::write("expected", bytes).unwrap();
    } else {
        let expected = fs::read("expected").unwrap();
        let diff = v
            .iter()
            .zip(expected.chunks_exact(4))
            .map(|(a, b)| (a - f32::from_le_bytes(b.try_into().unwrap())).abs())
            .fold(0., f32::max);
        println!(
            "next observed loss {loss}; weights {}; max absolute difference {diff}",
            v.len()
        );
        if mode == "resume" {
            assert_eq!(bytes, expected);
        } else {
            assert!(diff > 1e-5);
        }
    }
}
