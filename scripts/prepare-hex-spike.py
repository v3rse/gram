# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["coremltools==9.0", "numpy==2.4.4", "onnx==1.23.2", "onnxruntime==1.32.0", "tokenizers==0.23.1"]
# ///
"""Fetch the pinned Hex assets, convert the FP16 typing graph, and smoke-test both models."""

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
from coremltools.proto import MIL_pb2 as mil, Model_pb2
from tokenizers import Tokenizer

TYPING = "ios-typing-lm-v1"
CLEANUP = "model-cleanup-tagger-3"
FP16 = "HexTypingLM-38M-v1-fp16.zip"
CLEANUP_ONNX = "HexCleanupTagger-3-onnx.zip"
TYPING_ONNX_SHA256 = "e51c7cd63f1f0ced37259d0cfdf235da60dabacf0cea81b3a8df07b348bf3faf"
ARCHIVES = {
    TYPING: {
        FP16: "0e305a0231f344c31b68a06c29a582238e9c19a96b97f27f9ed21a2e3d4ba9a6",
        "HexTypingLM-38M-v1.zip": "a428076dae2b1ff6a5e1cbe666f4476e99f0f20fb18a828ba007f904c855b593",
    },
    CLEANUP: {
        CLEANUP_ONNX: "e8e468e3e36b45a0c62f6aab136a49ecb0de451e43690f02bffe5303140c42ce",
        "HexCleanupTagger-3-macos.zip": "7fe0c6d2d0330ad0ed7ceaf82c518cef4c04b12b28dfd12490a7dca9cdc1f603",
    },
}


def verify_sha256(path, expected):
    with path.open("rb") as stream:
        actual = hashlib.file_digest(stream, "sha256").hexdigest()
    if actual != expected:
        raise ValueError(f"{path.name}: unexpected SHA-256 {actual}")


def fetch(cache, tag, name):
    folder = cache / tag
    folder.mkdir(parents=True, exist_ok=True)
    archive = folder / name
    with tempfile.TemporaryDirectory(dir=folder) as temp:
        downloaded = archive
        if not archive.is_file():
            subprocess.run(
                ["gh", "release", "download", "-R", "anomalyco/hex", tag,
                 "--pattern", name, "--dir", temp],
                check=True,
            )
            downloaded = Path(temp) / name
        verify_sha256(downloaded, ARCHIVES[tag][name])
        if downloaded != archive:
            downloaded.replace(archive)
    return archive


def read_constant(value, blob):
    tensor = value.type.tensorType
    shape = [dim.constant.size for dim in tensor.dimensions]
    if value.HasField("blobFileValue"):
        if tensor.dataType != mil.FLOAT16 or value.blobFileValue.fileName != "@model_path/weights/weight.bin":
            raise ValueError("unexpected external constant")
        words = blob.read_fp16_data(value.blobFileValue.offset)
        return words.view(np.float16).astype(np.float32).reshape(shape)

    immediate = value.immediateValue.tensor
    match tensor.dataType:
        case mil.FLOAT16:
            return np.frombuffer(immediate.bytes.values, "<f2").astype(np.float32).reshape(shape)
        case mil.FLOAT32:
            return np.array(immediate.floats.values, dtype=np.float32).reshape(shape)
        case mil.INT32:
            return np.array(immediate.ints.values, dtype=np.int64).reshape(shape)
        case mil.BOOL:
            return np.array(immediate.bools.values, dtype=np.bool_).reshape(shape)
        case mil.STRING:
            return immediate.strings.values[0]
    raise ValueError(f"unexpected constant type {tensor.dataType}")


def convert(package, destination):
    coreml = package / "Data/com.apple.CoreML"
    model = Model_pb2.Model.FromString((coreml / "model.mlmodel").read_bytes())
    main = model.mlProgram.functions["main"]
    block = main.block_specializations[main.opset]
    blob = _BlobStorageReader(str(coreml / "weights/weight.bin"))
    constants = {}
    initializers = {}
    nodes = []

    for op in block.operations:
        out, = (value.name for value in op.outputs)
        inputs = {key: [arg.name for arg in value.arguments] for key, value in op.inputs.items()}
        if op.type == "const":
            constants[out] = read_constant(op.attributes["val"], blob)
            continue

        def ref(key):
            name, = inputs[key]
            if name in constants:
                initializers[name] = constants[name]
            return name

        def val(key):
            name, = inputs[key]
            return constants[name]

        def init(suffix, value):
            name = out + suffix
            initializers[name] = value
            return name

        def emit(kind, refs, target=out, **attrs):
            nodes.append(helper.make_node(kind, refs, [target], **attrs))

        match op.type:
            case "add" | "mul" | "sub" | "pow" | "greater_equal":
                kind = {"greater_equal": "GreaterOrEqual"}.get(op.type, op.type.title())
                emit(kind, [ref("x"), ref("y")])
            case "cast":
                if val("dtype") != "fp16":
                    raise ValueError("unexpected cast")
                emit("Cast", [ref("x")], to=TensorProto.FLOAT)
            case "expand_dims":
                emit("Unsqueeze", [ref("x"), ref("axes")])
            case "gather":
                if val("batch_dims") or val("validate_indices"):
                    raise ValueError("unexpected gather")
                emit("Gather", [ref("x"), ref("indices")], axis=int(val("axis")))
            case "select":
                emit("Where", [ref("cond"), ref("a"), ref("b")])
            case "reduce_mean":
                emit("ReduceMean", [ref("x"), ref("axes")], keepdims=int(val("keep_dims")))
            case "rsqrt":
                shifted = out + "_shifted"
                root = out + "_root"
                emit("Add", [ref("x"), ref("epsilon")], shifted)
                emit("Sqrt", [shifted], root)
                emit("Reciprocal", [root])
            case "linear":
                weight = init("_weight", val("weight").T)
                product = out + "_product"
                emit("MatMul", [ref("x"), weight], product)
                emit("Add", [product, ref("bias")])
            case "reshape":
                emit("Reshape", [ref("x"), ref("shape")])
            case "transpose":
                emit("Transpose", [ref("x")], perm=val("perm").tolist())
            case "slice_by_index":
                if inputs.keys() != {"x", "begin", "end", "end_mask"}:
                    raise ValueError("unexpected slice")
                ends = np.where(val("end_mask"), np.iinfo(np.int64).max, val("end"))
                emit("Slice", [ref("x"), ref("begin"), init("_ends", ends)])
            case "concat":
                if val("interleave"):
                    raise ValueError("unexpected interleave")
                values = inputs["values"]
                emit("Concat", values, axis=int(val("axis")))
            case "tile":
                emit("Tile", [ref("x"), ref("reps")])
            case "matmul":
                args = []
                for key in ("x", "y"):
                    name = ref(key)
                    if val("transpose_" + key):
                        transposed = out + "_" + key
                        emit("Transpose", [name], transposed, perm=[0, 1, 3, 2])
                        name = transposed
                    args.append(name)
                emit("MatMul", args)
            case "softmax":
                emit("Softmax", [ref("x")], axis=int(val("axis")))
            case "silu":
                sigmoid = out + "_sigmoid"
                emit("Sigmoid", [ref("x")], sigmoid)
                emit("Mul", [ref("x"), sigmoid])
            case _:
                raise ValueError(f"unsupported MIL operation {op.type}")

    graph = helper.make_graph(
        nodes, "HexTypingLM-38M-v1-fp16",
        [helper.make_tensor_value_info(name, TensorProto.INT64, [1, 32])
         for name in ("input_ids", "attention_mask")],
        [helper.make_tensor_value_info("logits", TensorProto.FLOAT, [1, 32, 48128])],
        [numpy_helper.from_array(array, name) for name, array in initializers.items()],
    )
    onnx_model = helper.make_model(graph, opset_imports=[helper.make_opsetid("", 18)], ir_version=9)
    onnx.checker.check_model(onnx_model, full_check=True)
    onnx.save(onnx_model, destination)


def cpu_session(path):
    options = ort.SessionOptions()
    options.intra_op_num_threads = 6
    options.inter_op_num_threads = 1
    return ort.InferenceSession(path, options, providers=["CPUExecutionProvider"])


def smoke_typing(folder):
    tokenizer = Tokenizer.from_file(str(folder / "tokenizer.json"))
    session = cpu_session(folder / "typing.onnx")

    def completion(prefix):
        ids = [0] + tokenizer.encode(prefix, add_special_tokens=False).ids
        pad = 32 - len(ids)
        return session.run(None, {
            "input_ids": np.array([ids + [2] * pad], dtype=np.int64),
            "attention_mask": np.array([[1] * len(ids) + [0] * pad], dtype=np.int64),
        })[0]

    prefix = completion("The capital of France is")
    suffix = completion("The capital of France is not")
    assert prefix.shape == (1, 32, 48128) and np.isfinite(prefix).all()
    position = len(tokenizer.encode("The capital of France is", add_special_tokens=False).ids)
    np.testing.assert_allclose(prefix[0, :position + 1], suffix[0, :position + 1], atol=2e-4)
    paris, = tokenizer.encode(" Paris", add_special_tokens=False).ids
    london, = tokenizer.encode(" London", add_special_tokens=False).ids
    assert prefix[0, position, paris] > prefix[0, position, london]


def smoke_cleanup(folder):
    tokenizer = Tokenizer.from_file(str(folder / "tokenizer.json"))
    encoded = tokenizer.encode("<asr:parakeet> <style:prose> I um I sent it.")
    ids = np.array([encoded.ids], dtype=np.int64)
    session = cpu_session(folder / "cleanup_tagger_v3.int8.onnx")
    heads = session.run(None, {"input_ids": ids, "attention_mask": np.ones_like(ids)})
    assert [head.shape for head in heads] == [(1, ids.size, n) for n in (15, 64, 64, 4, 11)]
    assert all(np.isfinite(head).all() for head in heads)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path, help="directory outside the source tree")
    args = parser.parse_args()
    cache = args.cache.resolve()
    repo = Path(__file__).resolve().parents[1]
    if cache.is_relative_to(repo):
        parser.error("use an asset cache outside the source tree")
    archives = {
        name: fetch(cache, tag, name)
        for tag, files in ARCHIVES.items() for name in files
    }
    cache.joinpath("prepared").mkdir(exist_ok=True)
    prepared = cache / "prepared"
    with tempfile.TemporaryDirectory(dir=cache) as temp:
        stage = Path(temp)
        with ZipFile(archives[FP16]) as z:
            z.extractall(stage)
        convert(stage / "HexTypingLM.mlpackage", stage / "typing.onnx")
        verify_sha256(stage / "typing.onnx", TYPING_ONNX_SHA256)
        smoke_typing(stage)
        with ZipFile(archives[CLEANUP_ONNX]) as z:
            z.extractall(stage)
        smoke_cleanup(stage / "cleanup-v3")
        for name in ("typing.onnx", "tokenizer.json"):
            shutil.move(stage / name, prepared / name)
    print(prepared)


if __name__ == "__main__":
    main()
