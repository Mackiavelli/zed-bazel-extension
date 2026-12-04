"""Macros for Acme projects."""

load("@rules_java//java:defs.bzl", "java_test")

DEFAULT_JVM_FLAGS = ["-Xmx1g"]

def acme_junit5_test(name, srcs = [], **kwargs):
    if not srcs:
        fail("srcs required")
    java_test(
        name = name,
        srcs = srcs,
        jvm_flags = DEFAULT_JVM_FLAGS,
        **kwargs
    )
