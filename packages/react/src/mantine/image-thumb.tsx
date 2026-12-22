// An inline image thumbnail that opens full-size in a centered modal.

import { Image, Modal, UnstyledButton } from "@mantine/core";
import { useDisclosure } from "@mantine/hooks";

import { dialogEscape } from "./escape";

export function ImageThumb({ src, alt }: { src: string; alt: string }) {
  const [opened, controls] = useDisclosure(false);

  return (
    <>
      <UnstyledButton className="drawboy-thumb" onClick={controls.open}>
        <Image alt={alt} className="drawboy-thumb-image" src={src} />
      </UnstyledButton>

      <Modal
        centered
        opened={opened}
        size="auto"
        withCloseButton={false}
        onClose={controls.close}
        {...dialogEscape(controls.close)}
      >
        <Image alt={alt} className="drawboy-thumb-full" src={src} />
      </Modal>
    </>
  );
}
