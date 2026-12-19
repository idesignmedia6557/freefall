"""Z.AI (GLM) and NVIDIA NIM: hosted OpenAI-format vendors with their own keys."""

import pytest

from freefall.cli import _key_vendor
from freefall.commands import NORM1000, PIXELS, model_space
from freefall.config import Config
from freefall.providers import ProviderError, get_provider


def test_zai_uses_its_key_endpoint_and_turns_thinking_off(monkeypatch):
    monkeypatch.setenv("ZAI_API_KEY", "zk-test")
    p = get_provider("zai:glm-4.6v", Config())
    assert p.name == "zai:glm-4.6v"
    assert p.base_url == "https://api.z.ai/api/paas/v4"
    assert p.headers()["authorization"] == "Bearer zk-test"
    assert p.payload([], [], 100)["thinking"] == {"type": "disabled"}
    assert p.coordinate_space == NORM1000
    assert _key_vendor("zai:glm-4.6v") == "zai"


def test_nvidia_uses_its_key_and_endpoint(monkeypatch):
    monkeypatch.setenv("NVIDIA_API_KEY", "nvapi-test")
    for spec in ("nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b", "nim:nvidia/nemotron-3.5-super-vl-120b-a12b"):
        p = get_provider(spec, Config())
        assert p.base_url == "https://integrate.api.nvidia.com/v1"
        assert p.headers()["authorization"] == "Bearer nvapi-test"
        assert "thinking" not in p.payload([], [], 100)
    assert _key_vendor("nim:x/y") == "nvidia"


def test_a_missing_key_is_named(monkeypatch):
    monkeypatch.delenv("ZAI_API_KEY", raising=False)
    monkeypatch.delenv("NVIDIA_API_KEY", raising=False)
    with pytest.raises(ProviderError, match="ZAI_API_KEY"):
        get_provider("zai:glm-4.6v", Config()).headers()
    with pytest.raises(ProviderError, match="NVIDIA_API_KEY"):
        get_provider("nvidia:a/b", Config()).headers()


def test_glm_vision_models_point_on_the_grid():
    assert model_space("glm-4.5v") == NORM1000
    assert model_space("z-ai/glm-4.6v-flash") == NORM1000
    assert model_space("glm-4.6") == PIXELS
