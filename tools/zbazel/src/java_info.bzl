"""zbazel: collects what an IDE needs to know about Java targets.

Written by `zbazel java sync` into `.eclipse/zbazel/` and applied with
`bazel build --aspects=//.eclipse/zbazel:java_info.bzl%zbazel_java_info`.

For every target with JavaInfo (and everything it depends on through deps,
exports and runtime_deps) it writes `<name>.zbazel-java.json`:
sources, dependency labels, output jars with their source jars, and the Java
language level of the toolchain. Output groups:
  zbazel_java_info  the JSON files (whole dependency closure)
  zbazel_java_jars  jars and source jars the IDE classpath points at
"""

load("@rules_java//java/common:java_info.bzl", "JavaInfo")

ZbazelJavaInfo = provider(
    doc = "Transitive zbazel outputs",
    fields = {
        "label": "Label of the Java target (resolves aliases), or None",
        "infos": "depset of .zbazel-java.json files",
        "jars": "depset of jars and source jars",
    },
)

_DEP_ATTRS = ["deps", "exports", "runtime_deps"]
_TOOLCHAIN = "@bazel_tools//tools/jdk:toolchain_type"

def _path(f):
    return f.path if f else None

def _as_list(value):
    if value == None:
        return []
    if type(value) == "depset":
        return value.to_list()
    return list(value)

def _deps(ctx, attr):
    return [d for d in getattr(ctx.rule.attr, attr, []) if type(d) == "Target"]

def _labels(ctx, attr):
    # An alias forwards the providers of its actual target: report that one.
    labels = []
    for d in _deps(ctx, attr):
        label = d[ZbazelJavaInfo].label if ZbazelJavaInfo in d else None
        labels.append(str(label if label else d.label))
    return labels

def _source_version(ctx):
    toolchain = ctx.toolchains[_TOOLCHAIN] if _TOOLCHAIN in ctx.toolchains else None
    java = getattr(toolchain, "java", None) if toolchain else None
    return getattr(java, "source_version", None) if java else None

def _impl(target, ctx):
    transitive_infos = []
    transitive_jars = []
    for attr in _DEP_ATTRS:
        for dep in _deps(ctx, attr):
            if ZbazelJavaInfo in dep:
                transitive_infos.append(dep[ZbazelJavaInfo].infos)
                transitive_jars.append(dep[ZbazelJavaInfo].jars)

    # Binaries are recorded even without JavaInfo, so ▶ "run" can find them
    # by main class (zbazel's target cache).
    is_binary = getattr(ctx.rule.attr, "main_class", None) != None
    if JavaInfo not in target and not is_binary:
        infos = depset(transitive = transitive_infos)
        jars = depset(transitive = transitive_jars)
        return [ZbazelJavaInfo(label = None, infos = infos, jars = jars)]

    java = target[JavaInfo] if JavaInfo in target else None
    outputs = []
    jars = []
    for out in (_as_list(getattr(java, "java_outputs", [])) if java else []):
        source_jars = _as_list(getattr(out, "source_jars", None))
        outputs.append({
            "class_jar": _path(out.class_jar),
            "compile_jar": _path(getattr(out, "compile_jar", None)),
            "source_jars": [f.path for f in source_jars],
            "generated_source_jar": _path(getattr(out, "generated_source_jar", None)),
        })
        jars.extend([f for f in [out.class_jar, getattr(out, "compile_jar", None)] if f])
        jars.extend(source_jars)

    srcs = []
    for src in getattr(ctx.rule.attr, "srcs", []):
        for f in src.files.to_list():
            if f.is_source and f.extension == "java":
                srcs.append(f.path)

    info = {
        "label": str(target.label),
        "kind": ctx.rule.kind,
        "package": target.label.package,
        "workspace_root": target.label.workspace_root,
        "srcs": srcs,
        "deps": _labels(ctx, "deps"),
        "exports": _labels(ctx, "exports"),
        "runtime_deps": _labels(ctx, "runtime_deps"),
        "outputs": outputs,
        "source_version": _source_version(ctx),
        "main_class": getattr(ctx.rule.attr, "main_class", None) or None,
    }
    info_file = ctx.actions.declare_file(target.label.name + ".zbazel-java.json")
    ctx.actions.write(info_file, json.encode(info))

    infos = depset([info_file], transitive = transitive_infos)
    all_jars = depset(jars, transitive = transitive_jars)
    return [
        ZbazelJavaInfo(label = target.label, infos = infos, jars = all_jars),
        OutputGroupInfo(zbazel_java_info = infos, zbazel_java_jars = all_jars),
    ]

zbazel_java_info = aspect(
    implementation = _impl,
    attr_aspects = _DEP_ATTRS,
    toolchains = [config_common.toolchain_type(_TOOLCHAIN, mandatory = False)],
)
