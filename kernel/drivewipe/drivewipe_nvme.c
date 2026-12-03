// SPDX-License-Identifier: GPL-2.0
/*
 * DriveWipe Kernel Module — NVMe admin command passthrough (retired)
 *
 * DW_IOC_NVME_CMD is kept in the ioctl table so its number is never reused,
 * but the module does not forward NVMe commands and does not advertise
 * DW_CAP_NVME.
 *
 * An out-of-tree module cannot forward a command safely: nvme_submit_sync_cmd()
 * and the controller's admin queue are internal to the NVMe driver, and the
 * NVMe character device's NVME_IOCTL_ADMIN_CMD handler reads its command
 * struct and data buffer with copy_from_user(), so a struct built in kernel
 * memory is rejected (EFAULT) on every kernel since set_fs() was removed.
 *
 * Userspace DriveWipe issues NVMe admin commands directly through
 * NVME_IOCTL_ADMIN_CMD on /dev/nvmeN, which needs nothing from this module.
 */

#include <linux/kernel.h>
#include <linux/errno.h>
#include <linux/uaccess.h>

#include "drivewipe_internal.h"
#include "drivewipe_ioctl.h"

int dw_nvme_command(struct dw_nvme_cmd __user *ucmd)
{
	(void)ucmd;
	return -EOPNOTSUPP;
}
