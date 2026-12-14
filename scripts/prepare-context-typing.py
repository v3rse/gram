# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["coremltools==9.0", "numpy==2.4.4", "onnx==1.23.2", "onnxruntime==1.32.0", "tokenizers==0.23.1"]
# ///
"""Build the INT8 typing model for the context spike (#106) from Hex's released weights.

The release is a Core ML package. This script copies its INT8 weights and per-row
scales unchanged into an ONNX graph of the same network. The graph takes any length
and returns the log probability of chosen tokens only.
"""

import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
from zipfile import ZipFile

# ONNX Runtime reads this before its Python API can disable telemetry.
os.environ["ORT_DISABLE_TELEMETRY"] = "1"

import numpy as np
import onnx
from onnx import TensorProto, helper, numpy_helper
import onnxruntime as ort
from coremltools.libmilstoragepython import _BlobStorageReader
from coremltools.proto import Model_pb2
from tokenizers import Tokenizer

TAG = "ios-typing-lm-v1"
ARCHIVE = "HexTypingLM-38M-v1.zip"
ARCHIVE_SHA256 = "a428076dae2b1ff6a5e1cbe666f4476e99f0f20fb18a828ba007f904c855b593"
OUTPUT_SHA256 = "4112523b20c1b3ba0abb2eba85f90cb4c76a550946cf8e91c38c4af8b25a859e"
LAYERS, HIDDEN, HEADS, KV_HEADS, HEAD_SIZE, VOCAB = 12, 384, 6, 2, 64, 48128
CONTEXT = 256  # the length the model was trained with
BLOCK = 128


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def fetch(cache):
    archive = cache / ARCHIVE
    if not archive.is_file():
        subprocess.run(
            ["gh", "release", "download", "-R", "anomalyco/hex", TAG,
             "--pattern", ARCHIVE, "--dir", str(cache)],
            check=True,
        )
    if sha256(archive) != ARCHIVE_SHA256:
        raise ValueError(f"{ARCHIVE}: unexpected SHA-256")
    return archive


def read_weights(package):
    """INT8 weights with their scales, and the FP16 norms, by PyTorch parameter name."""
    coreml = package / "Data/com.apple.CoreML"
    model = Model_pb2.Model.FromString((coreml / "model.mlmodel").read_bytes())
    main = model.mlProgram.functions["main"]
    blob = _BlobStorageReader(str(coreml / "weights/weight.bin"))

    def offset(value):
        return value.blobFileValue.offset

    quantized, norms = {}, {}
    for op in main.block_specializations[main.opset].operations:
        name = op.outputs[0].name
        if op.type == "constexpr_blockwise_shift_scale":
            data = op.inputs["data"].arguments[0].value
            scale = op.inputs["scale"].arguments[0].value
            shape = [dim.constant.size for dim in data.type.tensorType.dimensions]
            quantized[name.removesuffix("_to_fp16_quantized")] = (
                np.array(blob.read_int8_data(offset(data)), np.int8).reshape(shape),
                blob.read_fp16_data(offset(scale)).view(np.float16).astype(np.float32).reshape(-1),
            )
        elif op.type == "const" and name.endswith("norm_weight_to_fp16"):
            value = op.attributes["val"]
            norms[name.removesuffix("_to_fp16")] = (
                blob.read_fp16_data(offset(value)).view(np.float16).astype(np.float32).reshape(-1)
            )
    return quantized, norms


def build(quantized, norms, destination):
    nodes, constants = [], {}

    def const(name, value):
        constants.setdefault(name, value)
        return name

    def ints(*values):
        return const("i_" + "_".join(map(str, values)).replace("-", "m"), np.array(values, np.int64))

    def emit(kind, inputs, out, **attrs):
        nodes.append(helper.make_node(kind, inputs, [out], name=out, **attrs))
        return out

    def linear(x, weight, out):
        # The same INT8 values and row scales, stored in blocks of 128 columns.
        data, scale = quantized[weight]
        rows, columns = data.shape
        blocks = columns // BLOCK
        return emit(
            "MatMulNBits",
            [x,
             const(weight + "_q", (data.astype(np.int16) + 128).astype(np.uint8).reshape(rows, blocks, BLOCK)),
             const(weight + "_s", np.repeat(scale, blocks).reshape(rows, blocks))],
            out, domain="com.microsoft", K=columns, N=rows, bits=8, block_size=BLOCK, accuracy_level=4,
        )

    def norm(x, weight, out):
        # RMSNorm in the same order of operations as the release.
        square = emit("Mul", [x, x], out + "_square")
        mean = emit("ReduceMean", [square, ints(-1)], out + "_mean", keepdims=1)
        root = emit("Sqrt", [emit("Add", [mean, const("eps", np.float32(1e-5))], out + "_eps")], out + "_root")
        return emit("Mul", [emit("Div", [x, root], out + "_unit"), const(weight, norms[weight])], out)

    # Positions and the attention mask are inputs, so candidate words can branch off one
    # shared pass over the text instead of each repeating the whole left context.
    angle = np.outer(np.arange(CONTEXT), 10000.0 ** (-np.arange(0, HEAD_SIZE, 2) / HEAD_SIZE))
    angle = np.concatenate([angle, angle], axis=1).astype(np.float32)
    cos = emit("Gather", [const("cos", np.cos(angle)), "position_ids"], "cos_t")
    sin = emit("Gather", [const("sin", np.sin(angle)), "position_ids"], "sin_t")

    def heads(x, count, out):
        return emit("Transpose", [emit("Reshape", [x, ints(0, 0, count, HEAD_SIZE)], out + "_r")], out, perm=[0, 2, 1, 3])

    def rotate(x, out):
        half = HEAD_SIZE // 2
        low = emit("Slice", [x, ints(0), ints(half), ints(3)], out + "_low")
        high = emit("Slice", [x, ints(half), ints(HEAD_SIZE), ints(3)], out + "_high")
        turned = emit("Concat", [emit("Neg", [high], out + "_neg"), low], out + "_turned", axis=3)
        return emit("Add", [emit("Mul", [x, cos], out + "_c"), emit("Mul", [turned, sin], out + "_s")], out)

    def repeat(x, out):
        # Each key and value head serves three query heads, in order.
        order = np.repeat(np.arange(KV_HEADS), HEADS // KV_HEADS)
        return emit("Gather", [x, const("kv_order", order.astype(np.int64))], out, axis=1)

    embed, embed_scale = quantized["model_model_embed_tokens_weight"]
    rows = emit("Gather", [const("embed", embed), "input_ids"], "embed_rows")
    scale = emit("Gather", [const("embed_scale", embed_scale.reshape(-1, 1)), "input_ids"], "embed_rows_scale")
    x = emit("Mul", [emit("Cast", [rows], "embed_float", to=TensorProto.FLOAT), scale], "embedded")
    for layer in range(LAYERS):
        p, w = f"l{layer}_", f"model_model_layers_{layer}_"
        h = norm(x, w + "input_layernorm_weight", p + "in")
        q = rotate(heads(linear(h, w + "self_attn_q_proj_weight", p + "q0"), HEADS, p + "q1"), p + "q")
        k = repeat(rotate(heads(linear(h, w + "self_attn_k_proj_weight", p + "k0"), KV_HEADS, p + "k1"), p + "k2"), p + "k")
        v = repeat(heads(linear(h, w + "self_attn_v_proj_weight", p + "v0"), KV_HEADS, p + "v1"), p + "v")
        dots = emit("MatMul", [q, emit("Transpose", [k], p + "kt", perm=[0, 1, 3, 2])], p + "dots")
        weights = emit("Softmax", [emit("Add", [emit("Mul", [dots, const("root", np.float32(HEAD_SIZE**-0.5))], p + "scaled"), "mask"], p + "masked")], p + "weights", axis=-1)
        joined = emit("Reshape", [emit("Transpose", [emit("MatMul", [weights, v], p + "mix")], p + "mix_t", perm=[0, 2, 1, 3]), ints(0, 0, HIDDEN)], p + "joined")
        x = emit("Add", [x, linear(joined, w + "self_attn_o_proj_weight", p + "o")], p + "attended")
        h = norm(x, w + "post_attention_layernorm_weight", p + "post")
        gate = linear(h, w + "mlp_gate_proj_weight", p + "gate")
        gate = emit("Mul", [gate, emit("Sigmoid", [gate], p + "gate_s")], p + "silu")
        up = emit("Mul", [gate, linear(h, w + "mlp_up_proj_weight", p + "up")], p + "gated")
        x = emit("Add", [x, linear(up, w + "mlp_down_proj_weight", p + "down")], p + "out")

    flat = emit("Reshape", [norm(x, "model_model_norm_weight", "final"), ints(-1, HIDDEN)], "flat")
    chosen = emit("Gather", [flat, "positions"], "chosen")
    logits = linear(chosen, "model_model_embed_tokens_weight", "logits")
    total = emit("ReduceLogSumExp", [logits, ints(1)], "total", keepdims=0)
    emit("Sub", [emit("GatherND", [logits, "picks"], "picked"),
                 emit("Gather", [total, emit("Gather", ["picks", const("zero", np.int64(0))], "pick_rows", axis=1)], "picked_total")], "logprobs")

    graph = helper.make_graph(
        nodes, "HexTypingLM-38M-v1-int8",
        [helper.make_tensor_value_info("input_ids", TensorProto.INT64, [1, "length"]),
         helper.make_tensor_value_info("position_ids", TensorProto.INT64, ["length"]),
         helper.make_tensor_value_info("mask", TensorProto.FLOAT, ["length", "length"]),
         helper.make_tensor_value_info("positions", TensorProto.INT64, ["rows"]),
         helper.make_tensor_value_info("picks", TensorProto.INT64, ["picks", 2])],
        [helper.make_tensor_value_info("logprobs", TensorProto.FLOAT, ["picks"])],
        [numpy_helper.from_array(np.asarray(array), name) for name, array in constants.items()],
    )
    onnx.save(helper.make_model(
        graph, ir_version=9,
        opset_imports=[helper.make_opsetid("", 18), helper.make_opsetid("com.microsoft", 1)],
    ), destination)


def smoke(folder):
    tokenizer = Tokenizer.from_file(str(folder / "tokenizer.json"))
    session = ort.InferenceSession(folder / "typing-int8.onnx", providers=["CPUExecutionProvider"])

    def after(prefix, words):
        ids = [0] + tokenizer.encode(prefix, add_special_tokens=False).ids
        tokens = [tokenizer.encode(word, add_special_tokens=False).ids[0] for word in words]
        return session.run(None, {
            "input_ids": np.array([ids], np.int64),
            "position_ids": np.arange(len(ids)),
            "mask": np.triu(np.full((len(ids), len(ids)), -1e9, np.float32), 1),
            "positions": np.array([len(ids) - 1], np.int64),
            "picks": np.array([[0, token] for token in tokens], np.int64),
        })[0]

    paris, london = after("The capital of France is", [" Paris", " London"])
    assert paris > london and np.isfinite(paris)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path, help="directory outside the source tree")
    cache = parser.parse_args().cache.resolve()
    if cache.is_relative_to(Path(__file__).resolve().parents[1]):
        parser.error("use an asset cache outside the source tree")
    cache.mkdir(parents=True, exist_ok=True)
    archive = fetch(cache)
    with tempfile.TemporaryDirectory(dir=cache) as temp:
        stage = Path(temp)
        with ZipFile(archive) as z:
            z.extractall(stage)
        build(*read_weights(stage / "HexTypingLM.mlpackage"), stage / "typing-int8.onnx")
        if sha256(stage / "typing-int8.onnx") != OUTPUT_SHA256:
            raise ValueError("typing-int8.onnx: unexpected SHA-256")
        smoke(stage)
        for name in ("typing-int8.onnx", "tokenizer.json", "LICENSES.md"):
            shutil.move(stage / name, cache / name)
    print(cache)


if __name__ == "__main__":
    main()
