import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AllowlistGroup } from "../../src/features/assistants/AssistantDialogs";

afterEach(cleanup);

it("toggles names and keeps selected entries that are no longer installed", () => {
  const onChange = vi.fn();
  render(
    <AllowlistGroup
      title="可用的插件"
      empty="暂无已安装的插件"
      selected={["sales", "removed"]}
      options={[
        { name: "sales", label: "销售工具" },
        { name: "docs", label: "文档", note: "已停用" },
      ]}
      onChange={onChange}
    />,
  );
  expect(screen.getByText("已选 2 项")).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: /removed/ })).toBeChecked();
  expect(screen.getByText("当前不可用")).toBeInTheDocument();
  expect(screen.getByText("已停用")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: /文档/ }));
  expect(onChange).toHaveBeenLastCalledWith(["sales", "removed", "docs"]);
  fireEvent.click(screen.getByRole("checkbox", { name: /removed/ }));
  expect(onChange).toHaveBeenLastCalledWith(["sales"]);
});

it("shows the empty hint when nothing is installed or selected", () => {
  render(<AllowlistGroup title="可用的 Skill" empty="暂无独立安装的 Skill" selected={[]} options={[]} onChange={() => {}} />);
  expect(screen.getByText("暂无独立安装的 Skill")).toBeInTheDocument();
});

it("disables entries excluded by permitted allowlist and counts only effective selections", () => {
  const onChange = vi.fn();
  render(
    <AllowlistGroup
      title="可用的插件"
      empty="暂无已安装的插件"
      selected={["sales", "blocked"]}
      permitted={["sales", "docs"]}
      options={[
        { name: "sales", label: "销售工具" },
        { name: "docs", label: "文档" },
        { name: "blocked", label: "内部财务" },
      ]}
      onChange={onChange}
    />,
  );
  expect(screen.getByText("已选 1 项")).toBeInTheDocument();
  expect(screen.getByRole("checkbox", { name: /销售工具/ })).toBeChecked();
  expect(screen.getByRole("checkbox", { name: /内部财务/ })).toBeDisabled();
  expect(screen.getByRole("checkbox", { name: /内部财务/ })).not.toBeChecked();
  expect(screen.getByText("助理未开启")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: /文档/ }));
  expect(onChange).toHaveBeenLastCalledWith(["sales", "blocked", "docs"]);
});
