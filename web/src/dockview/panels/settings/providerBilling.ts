import type { CatalogProviderDto } from "../../../api/settings";

/** Plan ids are listed here; every other provider is API. */
const PLAN_PROVIDER_IDS: ReadonlySet<string> = new Set([
  "ark-coding",
  "ark-agent",
  "tencent-token",
  "aliyun-token",
  "moonshot-coding", // Kimi Code
  "minimax-token", // M Plan
  "opencode-go", // monthly subscription
  "cline", // ClinePass subscription
  "commandcode",
]);

// Unknown ids fall through to API.
type ProviderBillingGroup = "plan" | "api";

export function providerBillingGroup(id: string): ProviderBillingGroup {
  return PLAN_PROVIDER_IDS.has(id) ? "plan" : "api";
}

/** Custom providers form their own group ahead of the billing split. */
export function partitionProviders(providers: CatalogProviderDto[]): {
  plan: CatalogProviderDto[];
  api: CatalogProviderDto[];
  custom: CatalogProviderDto[];
} {
  const plan: CatalogProviderDto[] = [];
  const api: CatalogProviderDto[] = [];
  const custom: CatalogProviderDto[] = [];
  for (const p of providers) {
    if (p.source === "custom") custom.push(p);
    else if (providerBillingGroup(p.id) === "plan") plan.push(p);
    else api.push(p);
  }
  return { plan, api, custom };
}
