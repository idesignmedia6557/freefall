"""NVIDIA NIM hosted models (build.nvidia.com), OpenAI Chat Completions, streamed.

Spec `nvidia:<org/model>`, e.g. `nvidia:nvidia/nemotron-3.5-super-vl-120b-a12b`.
Key: NVIDIA_API_KEY (nvapi-...). Endpoint https://integrate.api.nvidia.com/v1;
config `[base_urls] nvidia` points at a NIM you run yourself. Freefall sends
screenshots, so pick a model that reads images (a VL or vision model)."""

from __future__ import annotations

from .base import ProviderError
from .openai_compatible import OpenAICompatibleProvider


class NvidiaProvider(OpenAICompatibleProvider):
    vendor = "nvidia"

    def headers(self) -> dict[str, str]:
        if not self._key:
            raise ProviderError("no NVIDIA API key (set NVIDIA_API_KEY)")
        return super().headers()


def create(model: str, config) -> NvidiaProvider:
    return NvidiaProvider(model, config.api_key("nvidia"), config.base_url("nvidia"))
